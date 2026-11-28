use std::collections::HashSet;
use std::sync::{Arc, RwLock};

use base64::Engine;

/// Centralized redaction registry. Every secret saved or resolved through `opensui-vault`
/// is registered here (raw + base64 + URL-encoded variants) so transcripts, logs, diffs,
/// and errors NEVER leak raw secrets.
#[derive(Debug, Default, Clone)]
pub struct RedactionRegistry {
    patterns: Arc<RwLock<HashSet<String>>>,
}

impl RedactionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a secret and its common encodings. Ignores trivially short strings (< 6 chars)
    /// to avoid corrupting normal English/code tokens.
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
        let guard = self.patterns.read().expect("redaction lock");
        if guard.is_empty() {
            return input.to_string();
        }
        // Replace longest patterns first to avoid partial match leaks.
        let mut sorted: Vec<&String> = guard.iter().collect();
        sorted.sort_by_key(|b| std::cmp::Reverse(b.len()));
        let mut out = input.to_string();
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
        assert_eq!(redacted, "raw=[REDACTED_SECRET] b64=[REDACTED_SECRET]");
    }
}
