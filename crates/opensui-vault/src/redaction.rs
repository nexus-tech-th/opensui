use std::collections::HashSet;
use std::sync::{Arc, OnceLock, RwLock};

use base64::Engine;
use regex::Regex;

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

    pub fn register_secret(&self, secret: &str) {
        if secret.len() < 6 {
            return;
        }
        let mut guard = self.patterns.write().expect("redaction lock");
        guard.insert(secret.to_string());
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        if b64.len() >= 8 {
            guard.insert(b64);
        }
        let url_encoded = url_encode_minimal(secret);
        if url_encoded != secret && url_encoded.len() >= 6 {
            guard.insert(url_encoded);
        }
    }

    pub fn redact_text(&self, input: &str) -> String {
        let mut out = input.to_string();
        for regex in builtin_regexes() {
            out = regex.replace_all(&out, "[REDACTED_SECRET]").into_owned();
        }
        let guard = self.patterns.read().expect("redaction lock");
        let mut sorted: Vec<&String> = guard.iter().collect();
        sorted.sort_by_key(|b| std::cmp::Reverse(b.len()));
        for pat in sorted {
            if out.contains(pat.as_str()) {
                out = out.replace(pat.as_str(), "[REDACTED_SECRET]");
            }
        }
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
                    out.insert(k.clone(), self.redact_json(v));
                }
                serde_json::Value::Object(out)
            }
            other => other.clone(),
        }
    }
}

/// Incremental redactor for streamed text. Token deltas can split a secret across
/// chunk boundaries (`sk-ab` then `cdef`), so redacting each chunk independently leaks
/// secret material. This redactor buffers input, emits only the longest prefix that
/// cannot still grow into a registered or built-in secret, and holds back:
///
/// 1. the longest suffix that is a proper prefix of any registered secret pattern, and
/// 2. the trailing contiguous run of secret-alphabet characters, which could still be
///    the incomplete middle of a built-in credential shape (API keys, tokens, JWTs).
///
/// `finish()` redacts and flushes any remaining holdback at end-of-stream.
#[derive(Debug, Clone)]
pub struct StreamingRedactor {
    registry: RedactionRegistry,
    pending: String,
}

impl StreamingRedactor {
    pub fn new(registry: RedactionRegistry) -> Self {
        Self {
            registry,
            pending: String::new(),
        }
    }

    /// Append one streamed chunk and return the redacted text that is provably safe to
    /// emit now. May return an empty string when everything is still held back.
    pub fn push(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        self.pending.push_str(chunk);
        let hold = self.holdback_len();
        let split = floor_char_boundary(&self.pending, self.pending.len() - hold);
        if split == 0 {
            return String::new();
        }
        let emit_raw: String = self.pending.drain(..split).collect();
        self.registry.redact_text(&emit_raw)
    }

    /// Redact and flush all remaining held-back bytes at end-of-stream.
    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        self.registry.redact_text(&rest)
    }

    /// Bytes currently held back for potential secret completion. Exposed for tests.
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn holdback_len(&self) -> usize {
        let buf = self.pending.as_bytes();
        let mut hold = trailing_secret_alphabet_run(buf);

        // Registered secrets may contain characters outside the token alphabet, so scan
        // every registered pattern for a proper-prefix suffix match as a second layer.
        let guard = self.registry.patterns.read().expect("redaction lock");
        for pat in guard.iter() {
            let pat = pat.as_bytes();
            if pat.len() < 2 {
                continue;
            }
            let max_k = pat.len().min(buf.len()).min(pat.len() - 1);
            for k in (1..=max_k).rev() {
                if buf.len() >= k && buf[buf.len() - k..] == pat[..k] {
                    hold = hold.max(k);
                    break;
                }
            }
        }
        hold.min(buf.len())
    }
}

/// Characters that credential material is typically composed of. A trailing run of
/// these can still grow into a complete secret when the next delta arrives.
fn is_secret_alphabet(b: u8) -> bool {
    matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9')
        || matches!(b, b'-' | b'_' | b'+' | b'/' | b'=' | b'.' | b'%' | b'~')
}

fn trailing_secret_alphabet_run(buf: &[u8]) -> usize {
    let mut n = 0usize;
    for &b in buf.iter().rev() {
        if is_secret_alphabet(b) {
            n += 1;
        } else {
            break;
        }
    }
    n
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
            // PEM private key blocks, including multiline bodies.
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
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
            // Explicit bearer credentials and pairing-style psk query parameters.
            r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{12,}",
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
            assert!(out.contains("[REDACTED_SECRET]"), "chunk size {chunk_size}: {out}");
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
        assert!(!out.contains("abcdef1234567890"), "partial key material leaked: {out}");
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
        assert!(!emitted.contains("mys"), "partial secret prefix emitted: {emitted}");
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
}
