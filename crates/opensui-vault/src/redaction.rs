use std::collections::HashSet;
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
#[derive(Debug, Default, Clone)]
pub struct RedactionRegistry {
    patterns: Arc<RwLock<HashSet<String>>>,
}

impl RedactionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an independent turn-local copy of the currently registered secret literals so
    /// per-turn ephemeral secrets (e.g. session tokens) can be registered without growing
    /// the long-lived daemon registry unboundedly across turns.
    pub fn fork_ephemeral(&self) -> Self {
        let snapshot = self.patterns.read().expect("redaction lock").clone();
        Self {
            patterns: Arc::new(RwLock::new(snapshot)),
        }
    }

    pub fn register_secret(&self, secret: &str) {
        if !has_minimum_secret_entropy(secret) {
            return;
        }
        let trimmed = secret.trim();
        let mut guard = self.patterns.write().expect("redaction lock");
        for candidate in [secret, trimmed] {
            if candidate.len() < 6 {
                continue;
            }
            guard.insert(candidate.to_string());
            let b64 = base64::engine::general_purpose::STANDARD.encode(candidate.as_bytes());
            if b64.len() >= 8 {
                guard.insert(b64);
            }
            let url_encoded = url_encode_minimal(candidate);
            if url_encoded != candidate && url_encoded.len() >= 6 {
                guard.insert(url_encoded);
            }
        }
    }

    fn redaction_spans(&self, input: &str) -> Vec<(usize, usize)> {
        let mut spans: Vec<(usize, usize)> = pem_private_key_spans(input);
        for regex in builtin_regexes() {
            for m in regex.find_iter(input) {
                if m.start() < m.end() {
                    spans.push((m.start(), m.end()));
                }
            }
        }
        spans.extend(transcript_auth_credential_spans(input));
        {
            let guard = self.patterns.read().expect("redaction lock");
            for pat in guard.iter() {
                if pat.is_empty() {
                    continue;
                }
                for (start, matched) in input.match_indices(pat.as_str()) {
                    spans.push((start, start + matched.len()));
                }
            }
        }
        spans.sort_unstable();
        spans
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
            return input.to_string();
        }
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
        for (start, end) in spans {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        let mut out = String::with_capacity(input.len());
        let mut cursor = 0usize;
        for (start, end) in merged {
            out.push_str(&input[cursor..start]);
            out.push_str("[REDACTED_SECRET]");
            cursor = end;
        }
        out.push_str(&input[cursor..]);
        out
    }

    pub fn redact_text(&self, input: &str) -> String {
        let mut streaming = StreamingRedactor::new(self.clone());
        let mut out = streaming.push(input);
        out.push_str(&streaming.finish());
        out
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

/// Byte spans of PEM private-key material. A block is complete only when the END label
/// exactly matches its BEGIN label. An unterminated or mismatched block is secret through
/// the end of the input: malformed key material must fail closed rather than leak.
fn pem_private_key_spans(input: &str) -> Vec<(usize, usize)> {
    pem_begin_regex()
        .captures_iter(input)
        .map(|captures| {
            let whole = captures.get(0).expect("pem begin match");
            let label = captures.get(1).expect("pem label").as_str();
            let end_marker = format!("-----END {label}-----");
            let search_from = whole.end();
            let end = input[search_from..]
                .find(&end_marker)
                .map(|idx| search_from + idx + end_marker.len())
                .unwrap_or(input.len());
            (whole.start(), end)
        })
        .collect()
}

fn unclosed_pem_begin_index(input: &str) -> Option<usize> {
    for captures in pem_begin_regex().captures_iter(input) {
        let whole = captures.get(0).expect("pem begin match");
        let label = captures.get(1).expect("pem label").as_str();
        let end_marker = format!("-----END {label}-----");
        if !input[whole.end()..].contains(&end_marker) {
            return Some(whole.start());
        }
    }
    None
}

/// Whether a fragment starting at `-----BEGIN ` can still lexically complete into a
/// valid `-----BEGIN ... PRIVATE KEY-----` header. Non-private-key blocks such as
/// certificates become impossible as soon as their closing hyphens start and must not
/// stall streaming redaction.
fn private_key_header_can_still_complete(fragment: &str) -> bool {
    let Some(rest) = fragment.strip_prefix("-----BEGIN ") else {
        return false;
    };
    if rest.contains('\n') || rest.contains('\r') {
        return false;
    }
    if let Some(dash) = rest.find('-') {
        let label = &rest[..dash];
        let closing = &rest[dash..];
        return !label.is_empty()
            && label
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == ' ')
            && label.ends_with("PRIVATE KEY")
            && "-----".starts_with(closing);
    }
    rest.chars()
        .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == ' ')
}

fn auth_credential_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:bearer|basic)[ \t]+([A-Za-z0-9._~+/=-]{8,})")
            .expect("authorization credential regex")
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
    auth_credential_regex()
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
    let mut raw_ranges = Vec::new();
    let mut start = 0;
    let bytes = input.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'\n' {
            raw_ranges.push((start, idx));
            idx += 1;
            start = idx;
        } else if bytes[idx] == b'\r' {
            raw_ranges.push((start, idx));
            idx += 1;
            if idx < bytes.len() && bytes[idx] == b'\n' {
                idx += 1;
            }
            start = idx;
        } else {
            idx += 1;
        }
    }
    raw_ranges.push((start, input.len()));
    raw_ranges
        .into_iter()
        .map(|(line_start, line_end)| {
            let line = &input[line_start..line_end];
            let trim_start = line_start + (line.len() - line.trim_start().len());
            let trim_end = line_end - (line.len() - line.trim_end().len());
            let mut authorization_context_starts = HashSet::new();
            if line.to_ascii_lowercase().contains("authorization") {
                for regex in [
                    authorization_assignment_context_regex(),
                    authorization_method_context_regex(),
                ] {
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

/// Builtin key-shape prefixes whose presence in an overlarge buffer marks the content
/// as suspect even before the full regex shape completes.
const KEY_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-",
    "eyJ",
    "AKIA",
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
];

/// Incremental redactor for streamed text. Token deltas can split a secret across
/// chunk boundaries (`sk-ab` then `cdef`), so redacting each chunk independently leaks
/// secret material.
///
/// Streaming line-context design: logical lines end at `\n`, `\r\n`, or a lone `\r`,
/// using one shared line definition for one-shot and streaming. Transcript credential
/// contexts use horizontal whitespace only, so line endings are hard boundaries.
/// One-shot `redact_text` is defined as one streaming push plus `finish()`. Untriggered
/// lines stream progressively behind only text that can still become a secret trigger.
/// Once a word-bounded Bearer/Basic/Authorization trigger, `-----BEGIN`, a built-in
/// credential prefix, or a registered-literal prefix is present, the rest of that line
/// is atomic: nothing more emits until the line ending, when complete-line redaction is
/// applied to context plus held bytes. If a redaction span intersects already-emitted
/// context, the held part fails closed. No partial flushes of triggered lines occur.
/// If a triggered line's held part exceeds 64 KiB before its ending, one redaction
/// marker replaces it and the rest of the line is swallowed; this documented residual
/// over-redacts long triggered lines but never under-redacts them. PEM remains a
/// line-level exact-label state machine, and a nested private-key BEGIN never releases.
///
/// In addition, the longest suffix that is a proper prefix of any registered secret
/// pattern and the trailing contiguous run of non-whitespace characters stay buffered
/// because they could still complete a registered or built-in credential shape.
/// `finish()` redacts and flushes any remaining holdback at end-of-stream.
#[derive(Debug, Clone)]
pub struct StreamingRedactor {
    registry: RedactionRegistry,
    pending: String,
    /// P0 R3g: after a suspect overflow drain, continuation bytes of the same secret
    /// token must never be emitted raw. While set, leading non-whitespace characters of
    /// each incoming chunk are discarded (they are conceptually inside the redacted
    /// token) until a whitespace terminator arrives.
    swallowing_secret_token: bool,
    /// P0 R3h: after an unclosed PEM block hits the size cap, every subsequent byte is
    /// conceptually inside the redacted key block and must be swallowed until a complete
    /// `-----END ...-----` marker arrives. Without this, continuation base64 lines after
    /// the cap leaked raw as plaintext.
    swallowing_pem: bool,
    /// Bounded (<=128 UTF-8-safe bytes) tail of the discarded PEM text, kept ONLY so a
    /// `-----END ` marker split across the cap/chunk boundary is still detected. Never
    /// emitted, never logged.
    pem_end_tail: String,
    /// Exact END marker matching the BEGIN label of the capped block. A mismatched
    /// `END ... PRIVATE KEY` marker is key material, never a release boundary.
    swallowing_pem_end_marker: String,
    /// Classification-only copy of the current logical line's already-emitted text.
    /// Bounded to the most recent 8 KiB and never re-emitted.
    line_context: String,
    /// Once a nested private-key BEGIN is observed inside capped PEM material, no END
    /// marker can prove the stream safe again; swallow permanently.
    pem_swallow_permanent: bool,
    swallowing_credential_line: bool,
}

impl StreamingRedactor {
    pub fn new(registry: RedactionRegistry) -> Self {
        Self {
            registry,
            pending: String::new(),
            swallowing_secret_token: false,
            swallowing_pem: false,
            pem_end_tail: String::new(),
            swallowing_pem_end_marker: String::new(),
            line_context: String::new(),
            pem_swallow_permanent: false,
            swallowing_credential_line: false,
        }
    }

    /// Append one streamed chunk and return the redacted text that is provably safe to
    /// emit now. May return an empty string when everything is still held back.
    ///
    /// Airtight ordering (P0 R3e): `emit_end` is computed on the RAW pending buffer
    /// BEFORE any redaction, and only the drained emit-prefix is redacted. Redacting the
    /// whole buffer first was unsound: a greedy credential regex could match an
    /// INCOMPLETE trailing token (`Bearer  abcdef123456` satisfies `{12,}` before the
    /// final `7890` arrives), burning the introducer context so the remainder leaked
    /// raw. Because the holdback keeps every potentially-incomplete secret fragment
    /// inside `pending`, the emit-prefix never contains a partial secret, and any
    /// COMPLETE secret inside it is redacted at emit time.
    pub fn push(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        // P0 R3h PEM swallow state machine: while a redacted key block is open, every
        // byte is swallowed until the COMPLETE end marker arrives. The bounded tail
        // carries at most 128 bytes forward so a marker split across chunk boundaries
        // (or right at the 64 KiB cap) is always detected.
        let mut pem_remainder: Option<String> = None;
        if self.swallowing_pem {
            if self.pem_swallow_permanent {
                return String::new();
            }
            let combined = format!("{}{chunk}", self.pem_end_tail);
            if pem_begin_regex().is_match(&combined) {
                self.pem_swallow_permanent = true;
                return String::new();
            }
            let marker = self.swallowing_pem_end_marker.clone();
            if marker.is_empty() {
                // Invariant violation: fail closed rather than treating an empty marker
                // as an immediate release boundary.
                return String::new();
            }
            match combined.find(&marker).map(|idx| idx + marker.len()) {
                Some(marker_end) => {
                    self.swallowing_pem = false;
                    self.pem_swallow_permanent = false;
                    self.swallowing_pem_end_marker.clear();
                    self.pem_end_tail.clear();
                    let rest = &combined[marker_end..];
                    if rest.is_empty() {
                        return String::new();
                    }
                    pem_remainder = Some(rest.to_string());
                }
                None => {
                    let tail_bytes = MAX_PEM_END_TAIL_BYTES.max(marker.len() + 1);
                    self.pem_end_tail = utf8_safe_tail(&combined, tail_bytes);
                    return String::new();
                }
            }
        }
        // P0 R3g swallow state machine: after a suspect overflow drain, the token's
        // continuation bytes are conceptually inside the redaction marker. Discard
        // leading non-whitespace until the whitespace terminator proves the token ended.
        let mut chunk = pem_remainder.as_deref().unwrap_or(chunk);
        let mut line_end_out = String::new();
        if self.swallowing_credential_line {
            let bytes = chunk.as_bytes();
            let end_pos = bytes.iter().position(|b| matches!(b, b'\r' | b'\n'));
            let Some(pos) = end_pos else {
                return line_end_out;
            };
            let mut end = pos + 1;
            if bytes[pos] == b'\r' && bytes.get(end) == Some(&b'\n') {
                end += 1;
            }
            line_end_out.push_str(&chunk[pos..end]);
            self.note_line_emission(&line_end_out);
            self.swallowing_credential_line = false;
            chunk = &chunk[end..];
            if chunk.is_empty() {
                return line_end_out;
            }
        }
        if self.swallowing_secret_token {
            let skip: usize = chunk
                .chars()
                .take_while(|c| !c.is_whitespace())
                .map(char::len_utf8)
                .sum();
            if skip == chunk.len() {
                // Entire chunk is token continuation: swallow it completely and stay
                // in the swallowing state for the next chunk.
                return String::new();
            }
            self.swallowing_secret_token = false;
            chunk = &chunk[skip..];
            if chunk.is_empty() {
                return String::new();
            }
        }
        self.pending.push_str(chunk);
        let mut out = String::new();
        if let Some(pem_emission) = self.contain_unclosed_pem() {
            out.push_str(&pem_emission);
        }
        if let Some(auth_emission) = self.contain_overlong_credential_line() {
            out.push_str(&auth_emission);
        }
        let emit_end = self.emit_end();
        if emit_end > 0 {
            out.push_str(&self.redact_pending_prefix(emit_end));
        }
        // P1 R3g: UNCONDITIONAL post-drain memory bound. The overflow drain runs after
        // normal emission regardless of whether anything was emitted — a small benign
        // prefix can otherwise ride out while a giant held-back tail overgrows the
        // buffer (e.g. `safe ` + 100k token chars emits `safe ` then must still drain).
        while self.pending.len() > MAX_PENDING_BYTES {
            let before_len = self.pending.len();
            let drained = self.overflow_drain();
            out.push_str(&drained);
            if self.pending.len() >= before_len {
                // Progress guarantee: never spin if a future drain path fails to shrink.
                break;
            }
        }
        format!("{line_end_out}{out}")
    }

    /// Bounded fail-safe drain for an overlarge pending buffer (P0/P1 R3g). Three cases:
    ///
    /// 1. The ENTIRE buffer is exactly `<introducer><whitespace>` (no token chars yet):
    ///    excess whitespace — never secret material — is emitted raw while a compressed
    ///    introducer sentinel (stem + one whitespace char) stays buffered, so a
    ///    subsequent token still completes the regex shape and redacts whole.
    /// 2. Suspect content (unclosed PEM, active introducer at end-of-buffer or before
    ///    the trailing non-whitespace run, builtin match, key-prefix, registered
    ///    literal): ALL of pending is drained — zero raw suspect bytes retained, because
    ///    a retained tail would later emit raw once its introducer context is gone. One
    ///    `[REDACTED_SECRET]` marker is emitted, and when the buffer ended mid-token the
    ///    `swallowing_secret_token` state machine discards continuation bytes.
    /// 3. Benign content (no secret-like context anywhere): the overflow prefix is
    ///    emitted through `redact_text` exactly like a normal emission, keeping only the
    ///    trailing `MAX_PENDING_BYTES / 2` bytes buffered for completion.
    fn overflow_drain(&mut self) -> String {
        const TAIL_BYTES: usize = MAX_PENDING_BYTES / 2;

        // Case 1: the ENTIRE buffer is exactly `<introducer><whitespace>` — no token
        // characters have arrived yet. Whitespace itself is never secret material, so
        // the excess whitespace is emitted raw while the compressed introducer sentinel
        // (stem + exactly one whitespace char) stays buffered: a subsequent token still
        // completes the regex shape and redacts whole. Any content before the
        // introducer disqualifies this case — collateral compression of user text is
        // only acceptable when the content is provably pure whitespace.
        let introducer_span = whitespace_tolerant_introducer_holdback(&self.pending);
        if introducer_span > 0 {
            let introducer_start = self.pending.len() - introducer_span;
            let before_introducer = &self.pending[..introducer_start];
            if before_introducer.trim().is_empty() {
                let core_len = self.pending.trim_end().len();
                if core_len < self.pending.len() {
                    let first_ws_len = self.pending[core_len..]
                        .chars()
                        .next()
                        .map(char::len_utf8)
                        .unwrap_or(0);
                    let sentinel_len = core_len + first_ws_len;
                    if self.pending.len() > sentinel_len {
                        let excess: String = self.pending.drain(sentinel_len..).collect();
                        let emission = self.registry.redact_text_atomic(&excess);
                        self.note_line_emission(&emission);
                        return emission;
                    }
                }
            }
        }

        // Unclosed PEM inside an overlarge buffer truncates exactly like the cap path:
        // redacted before-block text + one marker, zero raw bytes retained, and the PEM
        // swallowing state machine takes over until the end marker arrives.
        if let Some(begin) = self.unclosed_pem_clamp() {
            return self.enter_pem_swallowing(begin);
        }

        // Suspect detection mirrors the holdback analysis: unclosed PEM, introducer at
        // end-of-buffer or immediately before the trailing non-whitespace run (covers
        // Unicode-token continuations the regex charset cannot see), any builtin regex
        // match, builtin key-prefix, or registered literal presence.
        let nonws_run = trailing_non_whitespace_run(&self.pending);
        let introducer_before_run = nonws_run > 0
            && nonws_run < self.pending.len()
            && whitespace_tolerant_introducer_holdback(
                &self.pending[..self.pending.len() - nonws_run],
            ) > 0;
        let suspect = self.unclosed_pem_clamp().is_some()
            || introducer_span > 0
            || introducer_before_run
            || builtin_regexes()
                .iter()
                .any(|re| re.is_match(&self.pending))
            || KEY_PREFIXES
                .iter()
                .any(|prefix| self.pending.contains(prefix))
            || {
                let guard = self.registry.patterns.read().expect("redaction lock");
                guard
                    .iter()
                    .any(|pat| !pat.is_empty() && self.pending.contains(pat.as_str()))
            };

        if suspect {
            // P0 R3g: drain ALL of pending — retaining even a 32 KiB tail would keep raw
            // suspect bytes whose introducer context was in the drained prefix, and they
            // would later emit raw. The entire buffer collapses into ONE marker. If the
            // drained buffer ended mid-token (non-whitespace tail), the swallowing state
            // machine discards the token's continuation bytes in subsequent chunks.
            let ended_mid_token = self
                .pending
                .chars()
                .last()
                .map(|c| !c.is_whitespace())
                .unwrap_or(false);
            self.pending.clear();
            if ended_mid_token {
                self.swallowing_secret_token = true;
            }
            let emission = "[REDACTED_SECRET]".to_string();
            self.note_line_emission(&emission);
            return emission;
        }

        // Benign content: no secret-like context anywhere, so the overflow prefix is
        // emitted through redact_text exactly like a normal emission. The trailing
        // TAIL_BYTES stay buffered so the trailing non-whitespace run can still
        // complete — benign text is never destroyed.
        let registered_prefix_retain = {
            let guard = self.registry.patterns.read().expect("redaction lock");
            guard
                .iter()
                .map(|pat| proper_prefix_suffix_len(self.pending.as_bytes(), pat.as_bytes()))
                .max()
                .unwrap_or(0)
        };
        let tail_len = TAIL_BYTES
            .max(registered_prefix_retain)
            .min(self.pending.len());
        let mut drain_end = self.pending.len() - tail_len;
        drain_end = floor_char_boundary(&self.pending, drain_end);
        if drain_end == 0 {
            return String::new();
        }
        let drained: String = self.pending.drain(..drain_end).collect();
        let emission = self.registry.redact_text_atomic(&drained);
        self.note_line_emission(&emission);
        emission
    }

    /// Byte index up to which the raw pending buffer is provably safe to emit: every
    /// byte at or after this index could still grow into (or sit inside) an incomplete
    /// secret and therefore stays buffered.
    fn emit_end(&self) -> usize {
        let hold = self.holdback_len();
        let pem_clamp = self.unclosed_pem_clamp();
        let mut end = self.pending.len().saturating_sub(hold);
        if let Some(clamp) = pem_clamp {
            end = end.min(clamp);
        }
        // Critical straddle guard: a COMPLETE secret occurrence straddling the emit
        // boundary would be split — its prefix emitted raw, its remainder contextless.
        // Punctuation/Unicode secrets (`abc!def`) are exactly the cases the
        // non-whitespace holdback cannot see, so clamp the boundary before the secret.
        // The guard covers BOTH registered literal patterns and every built-in regex
        // shape, iterated to a FIXED POINT (P0 R3f): clamping `end` backward for a
        // built-in match can move it inside an EARLIER registered-literal occurrence
        // (or vice versa), so both scans repeat until `end` stops moving. Termination
        // is guaranteed because `end` decreases strictly monotonically and is bounded
        // below by zero.
        loop {
            let prev = end;
            {
                let guard = self.registry.patterns.read().expect("redaction lock");
                for pat in guard.iter() {
                    if pat.is_empty() {
                        continue;
                    }
                    for (start, matched) in self.pending.match_indices(pat.as_str()) {
                        let secret_end = start + matched.len();
                        if start < end && secret_end > end {
                            end = end.min(start);
                        }
                    }
                }
            }
            for (start, secret_end) in pem_private_key_spans(&self.pending) {
                if start < end && secret_end > end {
                    end = end.min(start);
                }
            }
            for regex in builtin_regexes() {
                for m in regex.find_iter(&self.pending) {
                    if m.start() < end && m.end() > end {
                        end = end.min(m.start());
                    }
                }
            }
            if end == prev {
                break;
            }
        }
        floor_char_boundary(&self.pending, end)
    }

    /// Redact and flush all remaining held-back bytes at end-of-stream. Everything still
    /// buffered is by definition the tail of the stream: it cannot grow further, so a
    /// single whole-buffer redaction pass is exactly correct here.
    pub fn finish(&mut self) -> String {
        // P0 R3h: end-of-stream resets both swallowing states. The discarded PEM tail is
        // detection-only context — it is NEVER emitted, even here.
        self.swallowing_pem = false;
        self.swallowing_secret_token = false;
        self.pem_end_tail.clear();
        self.swallowing_pem_end_marker.clear();
        self.pem_swallow_permanent = false;
        self.swallowing_credential_line = false;
        if let Some(begin) = unclosed_pem_begin_index(&self.pending) {
            let mut emission = self.redact_pending_prefix(begin);
            self.pending.clear();
            emission.push_str("[REDACTED_SECRET]");
            return emission;
        }
        let end = self.pending.len();
        self.redact_pending_prefix(end)
    }

    /// Enter exact-label PEM swallowing after truncating an unclosed block. This is
    /// shared by the PEM-tail cap and the total-pending overflow path so neither can
    /// enter the state without the expected END marker.
    fn enter_pem_swallowing(&mut self, begin: usize) -> String {
        let label = pem_begin_regex()
            .captures_iter(&self.pending)
            .find_map(|captures| {
                let whole = captures.get(0)?;
                (whole.start() == begin)
                    .then(|| captures.get(1).expect("pem label").as_str().to_string())
            })
            .expect("unclosed pem clamp must have a begin label");
        let end_marker = format!("-----END {label}-----");
        assert!(!end_marker.is_empty(), "PEM end marker must never be empty");
        self.swallowing_pem_end_marker = end_marker;
        let mut emission = self.redact_pending_prefix(begin);
        let discarded = std::mem::take(&mut self.pending);
        let outer_header_len = pem_begin_regex()
            .find(&discarded)
            .expect("discarded PEM text starts with its BEGIN header")
            .end();
        let discarded_body = &discarded[outer_header_len..];
        if pem_begin_regex().is_match(discarded_body) {
            self.pem_swallow_permanent = true;
        }
        let tail_bytes = MAX_PEM_END_TAIL_BYTES.max(self.swallowing_pem_end_marker.len() + 1);
        self.pem_end_tail = utf8_safe_tail(discarded_body, tail_bytes);
        self.swallowing_pem = true;
        emission.push_str("[REDACTED_SECRET]");
        emission
    }

    /// Redact the pending prefix using the complete current logical line as
    /// classification context. Redaction spans are computed on
    /// `line_context + pending`; only intersections with the pending prefix being
    /// drained are emitted. The already-emitted context is never repeated.
    fn redact_pending_prefix(&mut self, emit_len: usize) -> String {
        let emit_len = floor_char_boundary(&self.pending, emit_len.min(self.pending.len()));
        if emit_len == 0 {
            return String::new();
        }
        let context_len = self.line_context.len();
        let combined = format!("{}{}", self.line_context, self.pending);
        let absolute_end = context_len + emit_len;
        let mut spans = Vec::new();
        let mut intersects_context = false;
        for (start, end) in self.registry.redaction_spans(&combined) {
            if start < context_len && end > context_len {
                intersects_context = true;
            }
            if end <= context_len || start >= absolute_end {
                continue;
            }
            let clipped_start = start.max(context_len);
            let clipped_end = end.min(absolute_end);
            if clipped_start < clipped_end {
                spans.push((clipped_start - context_len, clipped_end - context_len));
            }
        }
        spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in spans {
            if let Some(last) = merged.last_mut() {
                if start <= last.1 {
                    last.1 = last.1.max(end);
                    continue;
                }
            }
            merged.push((start, end));
        }
        let prefix = &self.pending[..emit_len];
        if intersects_context {
            self.pending.drain(..emit_len);
            let out = "[REDACTED_SECRET]".to_string();
            self.note_line_emission(&out);
            return out;
        }
        let mut out = String::with_capacity(prefix.len());
        let mut cursor = 0usize;
        for (start, end) in merged {
            out.push_str(&prefix[cursor..start]);
            out.push_str("[REDACTED_SECRET]");
            cursor = end;
        }
        out.push_str(&prefix[cursor..]);
        self.pending.drain(..emit_len);
        self.note_line_emission(&out);
        out
    }

    /// Track emitted text as classification-only context for the current logical line.
    /// Newline and carriage-return characters reset it; only the most recent 8 KiB are
    /// retained and the bytes are never emitted again.
    fn note_line_emission(&mut self, emitted: &str) {
        for ch in emitted.chars() {
            if ch == '\n' || ch == '\r' {
                self.line_context.clear();
            } else {
                self.line_context.push(ch);
            }
        }
        const LINE_CONTEXT_BYTES: usize = 8 * 1024;
        if self.line_context.len() > LINE_CONTEXT_BYTES {
            self.line_context = utf8_safe_tail(&self.line_context, LINE_CONTEXT_BYTES);
        }
    }

    /// Triggered lines are atomic. If the held part crosses the hard 64 KiB memory
    /// bound before a line ending, fail closed with one marker and swallow the rest of
    /// that line. This is over-redaction, never partial credential release.
    fn contain_overlong_credential_line(&mut self) -> Option<String> {
        if self.unclosed_pem_clamp().is_some() {
            return None;
        }
        let line_start = logical_line_start(&self.pending);
        let line = &self.pending[line_start..];
        if !transcript_trigger_regex().is_match(line) || line.len() <= MAX_PENDING_BYTES {
            return None;
        }
        let mut emission = self.redact_pending_prefix(line_start);
        self.pending.clear();
        self.swallowing_credential_line = true;
        emission.push_str("[REDACTED_SECRET]");
        Some(emission)
    }

    /// If an unclosed PEM block grows beyond the safety cap, truncate it fail-safe:
    /// emit the redacted text strictly BEFORE the block plus one marker, clear the
    /// buffer, and enter the PEM swallowing state so continuation body lines can never
    /// leak raw. Returns the emission when truncation fired.
    fn contain_unclosed_pem(&mut self) -> Option<String> {
        const PEM_CAP: usize = 64 * 1024;
        let begin = self.unclosed_pem_clamp()?;
        if self.pending.len() - begin <= PEM_CAP {
            return None;
        }
        Some(self.enter_pem_swallowing(begin))
    }

    /// Byte index of an unclosed `-----BEGIN ` marker: a BEGIN with no subsequent END.
    /// Everything from that index onward is suspect key material and must not be emitted
    /// until the END marker arrives (at which point the built-in PEM regex has already
    /// redacted the complete block).
    fn unclosed_pem_clamp(&self) -> Option<usize> {
        unclosed_pem_begin_index(&self.pending)
    }

    /// Bytes currently held back for potential secret completion. Exposed for tests.
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn holdback_len(&self) -> usize {
        let buf = self.pending.as_bytes();
        // P0 R3f: the trailing holdback run is trailing NON-WHITESPACE, not a fixed
        // credential alphabet. Built-in shapes like `psk=[^\s&]+` accept punctuation
        // and Unicode, so an alphabet-only run split `psk=abc!` at the `!` and emitted
        // it raw before the remainder arrived. Non-whitespace is also exactly the
        // complement of what the credential regexes accept as terminators, so a token
        // is only ever emitted once a whitespace boundary proves it complete.
        let mut hold = trailing_non_whitespace_run(&self.pending);

        // Word-bounded Authorization/Bearer/Basic triggers are line-scoped. A complete
        // trigger holds the pending line until a logical line ending; the bounded
        // already-emitted line context supplies any prefix emitted before the trigger.
        let line_start = logical_line_start(&self.pending);
        let current_line = &self.pending[line_start..];
        let registered_or_builtin_trigger = current_line.contains("-----BEGIN")
            || KEY_PREFIXES
                .iter()
                .any(|prefix| current_line.contains(prefix))
            || {
                let guard = self.registry.patterns.read().expect("redaction lock");
                guard.iter().any(|pat| {
                    !pat.is_empty()
                        && (current_line.contains(pat.as_str())
                            || proper_prefix_suffix_len(current_line.as_bytes(), pat.as_bytes()) > 0)
                })
            };
        if transcript_trigger_regex().is_match(current_line) || registered_or_builtin_trigger {
            hold = hold.max(current_line.len());
        }

        // A trailing fragment of a PEM BEGIN marker or header can still grow into a key
        // block. Hold the whole fragment, including the exact whitespace-terminated
        // `-----BEGIN ` prefix; emitting that prefix would strip the context needed by
        // the unclosed-block clamp when the label arrives in a later chunk.
        hold = hold.max(prefix_suffix_suffix_len_ci(buf, b"-----BEGIN "));
        if let Some(begin) = self.pending.rfind("-----BEGIN ") {
            let fragment = &self.pending[begin..];
            if !pem_begin_regex().is_match(fragment)
                && private_key_header_can_still_complete(fragment)
            {
                hold = hold.max(self.pending.len() - begin);
            }
        }
        // Trailing credential introducers can precede a built-in bearer/psk match. The
        // introducer is held back even at FULL length (`1..=len`, not just proper
        // prefixes): emitting `"Bearer "` before the token chunk arrives would strip the
        // very context the redaction regex needs, so the token would then leak raw.
        for introducer in CREDENTIAL_INTRODUCERS {
            let introducer_hold = prefix_suffix_suffix_len_ci(buf, introducer);
            if introducer_hold > 0 && suffix_has_left_word_boundary(buf, introducer_hold) {
                hold = hold.max(introducer_hold);
            }
        }
        // P0 R3d: whitespace-tolerant introducer-at-end holdback. `Bearer\s+` in the
        // credential regex matches MULTIPLE spaces/tabs, so an exact trailing
        // `"Bearer  "` (introducer + extra whitespace) must be held back whole —
        // emitting it before the token chunk arrives strips the regex context and the
        // token leaks raw. This covers the introducer stem, any `=`/`:` separator, and
        // all intervening trailing ASCII whitespace.
        hold = hold.max(whitespace_tolerant_introducer_holdback(&self.pending));
        // `<introducer><ws><trailing_secret_alphabet_run>`: when the buffer ends with
        // secret alphabet characters immediately preceded by a credential introducer
        // (with any amount of intervening whitespace), the introducer itself must be
        // inside the holdback window too — otherwise the alphabet run is held but the
        // introducer is emitted, and when the rest of the token arrives the regex can
        // no longer match the introducer-less fragment.
        let nonws_run = trailing_non_whitespace_run(&self.pending);
        if nonws_run > 0 && nonws_run < buf.len() {
            // `nonws_run` is summed from char lengths, so this boundary is always a
            // valid UTF-8 char boundary.
            let before = &self.pending[..self.pending.len() - nonws_run];
            let introducer_span = whitespace_tolerant_introducer_holdback(before);
            if introducer_span > 0 {
                hold = hold.max(nonws_run + introducer_span);
            }
            for introducer in CREDENTIAL_INTRODUCERS {
                if ends_with_ci(before.as_bytes(), introducer)
                    && suffix_has_left_word_boundary(before.as_bytes(), introducer.len())
                {
                    hold = hold.max(nonws_run + introducer.len());
                }
            }
        }

        // Registered secrets may contain characters outside the token alphabet
        // (punctuation, spaces, Unicode — anything), so scan every registered pattern for
        // a proper-prefix suffix match as the strongest layer.
        let guard = self.registry.patterns.read().expect("redaction lock");
        for pat in guard.iter() {
            hold = hold.max(proper_prefix_suffix_len(buf, pat.as_bytes()));
        }
        hold.min(buf.len())
    }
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

/// Byte length of the trailing contiguous run of NON-WHITESPACE characters. Uses
/// Unicode `char::is_whitespace` (matching the regex `\s` family, including vertical
/// tab and NBSP): any trailing fragment not yet terminated by whitespace can still
/// grow into a complete secret when the next delta arrives, so it stays buffered.
fn trailing_non_whitespace_run(s: &str) -> usize {
    let mut run = 0usize;
    for c in s.chars() {
        if c.is_whitespace() {
            run = 0;
        } else {
            run += c.len_utf8();
        }
    }
    run
}

/// Built-in credential introducers whose presence immediately before token material is
/// what the credential regexes key on. Matched case-insensitively.
const CREDENTIAL_INTRODUCERS: &[&[u8]] = &[
    b"bearer ",
    b"basic ",
    b"token=",
    b"api_key=",
    b"apikey=",
    b"secret=",
    b"password=",
    b"authorization: ",
    b"psk=",
];

fn suffix_has_left_word_boundary(buf: &[u8], suffix_len: usize) -> bool {
    if suffix_len == 0 || suffix_len > buf.len() {
        return false;
    }
    let start = buf.len() - suffix_len;
    if start == 0 {
        return true;
    }
    let before = char::from(buf[start - 1]);
    !(before.is_ascii_alphanumeric() || before == '_')
}

/// Case-insensitive suffix check for ASCII introducers.
fn ends_with_ci(buf: &[u8], pat: &[u8]) -> bool {
    buf.len() >= pat.len()
        && buf[buf.len() - pat.len()..]
            .iter()
            .zip(pat.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Maximum tail retained for detecting a split exact END marker. Longer markers
/// dynamically extend this bound by their own length plus one byte.
const MAX_PEM_END_TAIL_BYTES: usize = 512;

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

/// Credential introducer stems (without their trailing separator). The separator —
/// whitespace for `bearer`/`authorization`, `=` for `token`/`api_key`/`apikey`/`secret`/
/// `password`/`psk`, `:` for `authorization` — plus any amount of trailing ASCII
/// whitespace is handled generically by `whitespace_tolerant_introducer_holdback`.
const INTRODUCER_STEMS: &[&[u8]] = &[
    b"bearer",
    b"basic",
    b"authorization",
    b"token",
    b"api_key",
    b"apikey",
    b"secret",
    b"password",
    b"psk",
];

/// Length of the trailing `<stem>[=:whitespace separators]<trailing whitespace>` span
/// at the end of `buf` — zero if the buffer does not end with a credential introducer.
/// Trailing ASCII whitespace (capped at 64 bytes) is stripped first, then an optional
/// single `=`/`:` separator, then the stem itself is matched case-insensitively. The
/// returned span covers stem + separator + ALL intervening whitespace so none of the
/// introducer context can be emitted ahead of the token it introduces. Overholding
/// (e.g. ordinary prose ending in the word "token") is safe: emission is merely
/// delayed, never wrong.
fn whitespace_tolerant_introducer_holdback(s: &str) -> usize {
    // P0 R3e Bug B: NO fixed whitespace cutoff. `Bearer\s+` accepts any run of
    // whitespace, so every contiguous trailing whitespace byte back to the introducer
    // must be included in the holdback — the only bound is the buffer itself (and the
    // hard 64 KiB pending memory bound on total unbounded growth).
    // P0 R3f: whitespace classification uses Unicode `char::is_whitespace` (matching
    // the regex `\s` family — vertical tab U+000B and NBSP U+00A0 included), so a
    // token can never slip through an exotic whitespace the regex would accept.
    let core = s.trim_end();
    // Strip at most one explicit `=`/`:` separator sitting between stem and whitespace,
    // plus any whitespace before that separator (`token = `).
    let stem_region = if core.ends_with('=') || core.ends_with(':') {
        core[..core.len() - 1].trim_end()
    } else {
        core
    };
    let stem_bytes = stem_region.as_bytes();
    for stem in INTRODUCER_STEMS {
        if ends_with_ci(stem_bytes, stem) {
            let stem_start = stem_region.len() - stem.len();
            let word_bounded = stem_region[..stem_start]
                .chars()
                .last()
                .map(|ch| !(ch.is_alphanumeric() || ch == '_'))
                .unwrap_or(true);
            if word_bounded {
                return s.len() - (stem_region.len() - stem.len());
            }
        }
    }
    0
}

/// Length of the longest suffix of `buf` that is a prefix of `pat` — INCLUDING the
/// full pattern length — matched case-insensitively. Unlike `proper_prefix_suffix_len`
/// this holds back an exact trailing introducer (`"Bearer "`) so it is never emitted
/// ahead of the token it introduces.
fn prefix_suffix_suffix_len_ci(buf: &[u8], pat: &[u8]) -> usize {
    if pat.len() < 2 {
        return 0;
    }
    let max_k = pat.len().min(buf.len());
    for k in (1..=max_k).rev() {
        if buf.len() >= k
            && buf[buf.len() - k..]
                .iter()
                .zip(pat[..k].iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            return k;
        }
    }
    0
}

/// Length of the longest suffix of `buf` that is a proper prefix of `pat`. Byte-exact,
/// so it works uniformly for punctuation, whitespace, and multibyte Unicode secrets.
fn proper_prefix_suffix_len(buf: &[u8], pat: &[u8]) -> usize {
    if pat.len() < 2 {
        return 0;
    }
    let max_k = pat.len().min(buf.len()).min(pat.len() - 1);
    for k in (1..=max_k).rev() {
        if buf.len() >= k && buf[buf.len() - k..] == pat[..k] {
            return k;
        }
    }
    0
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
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
        let text = "sk-ant-api03-abcdef1234567890 ghp_12345678901234567890 AKIAABCDEFGHIJKLMNOP Bearer abcdef1234567890 psk=deadbeef eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature";
        let redacted = reg.redact_text(text);
        assert!(!redacted.contains("sk-ant-api03"));
        assert!(!redacted.contains("ghp_"));
        assert!(!redacted.contains("AKIA"));
        assert!(!redacted.contains("abcdef1234567890"));
        assert!(!redacted.contains("deadbeef"));
        assert!(!redacted.contains("eyJhbGci"));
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
        assert!(out.is_empty() || !out.contains("trailingtoken"));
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
    fn benign_overflow_retains_long_url_encoded_registered_literal_prefix() {
        let reg = RedactionRegistry::new();
        let secret = "+".repeat(16_384);
        reg.register_secret(&secret);
        let encoded = url_encode_minimal(&secret);
        assert!(encoded.len() > 32 * 1024);
        let prefix_len = 48_000;
        let first = format!(
            "{}{}",
            "x".repeat(20_000),
            &encoded[..prefix_len]
        );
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
        assert_eq!(out, "[REDACTED_SECRET]\nsuffix");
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
    fn dense_transcript_credentials_scan_in_bounded_time() {
        let input = "Bearer abcdef1234 ".repeat(20_000);
        let redaction = RedactionRegistry::new();
        let started = std::time::Instant::now();
        let redacted = redaction.redact_text(&input);
        let elapsed = started.elapsed();
        assert!(!redacted.contains("abcdef1234"));
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "dense transcript scan took {elapsed:?}"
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
            assert_ne!(
                redaction.redact_text(value),
                value,
                "transcript policy must redact {value}"
            );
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
