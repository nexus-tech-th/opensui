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
}
