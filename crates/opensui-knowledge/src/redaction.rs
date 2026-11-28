use std::sync::OnceLock;

use opensui_vault::RedactionRegistry;
use regex::Regex;

use crate::error::{KnowledgeError, KnowledgeResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactionStatus {
    Passed,
    Redacted,
    Blocked,
}

impl RedactionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "PASSED",
            Self::Redacted => "REDACTED",
            Self::Blocked => "BLOCKED",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RedactionOutcome {
    pub text: String,
    pub status: RedactionStatus,
    pub block_reason: Option<String>,
}

/// Redact registered vault secrets and independently reject common unregistered secret shapes.
/// Error messages intentionally contain only the classifier reason, never the matched text.
pub fn redact_and_classify(input: &str, registry: &RedactionRegistry) -> RedactionOutcome {
    // Classify the original text before vault redaction. Otherwise a built-in vault
    // detector would replace the token first and the memory pipeline could mistake the
    // resulting marker for benign long-lived prose.
    if let Some(reason) = secret_like_reason(input) {
        return RedactionOutcome {
            text: registry.redact_text(input),
            status: RedactionStatus::Blocked,
            block_reason: Some(reason.to_string()),
        };
    }
    let redacted = registry.redact_text(input);
    if let Some(reason) = secret_like_reason(&redacted) {
        return RedactionOutcome {
            text: redacted,
            status: RedactionStatus::Blocked,
            block_reason: Some(reason.to_string()),
        };
    }
    let status = if redacted == input {
        RedactionStatus::Passed
    } else {
        RedactionStatus::Redacted
    };
    RedactionOutcome {
        text: redacted,
        status,
        block_reason: None,
    }
}

/// Memory is canonical long-lived prose, so it rejects secret material outright instead of
/// storing a redaction marker that would lose the user's intended lesson.
pub fn ensure_no_secret_material(input: &str, registry: &RedactionRegistry) -> KnowledgeResult<()> {
    if registry.redact_text(input) != input {
        return Err(KnowledgeError::SecretDetected(
            "registered vault secret material is not allowed in memory".to_string(),
        ));
    }
    if let Some(reason) = secret_like_reason(input) {
        return Err(KnowledgeError::SecretDetected(reason.to_string()));
    }
    Ok(())
}

fn secret_like_reason(input: &str) -> Option<&'static str> {
    static PRIVATE_KEY: OnceLock<Regex> = OnceLock::new();
    static TOKEN_SHAPES: OnceLock<Regex> = OnceLock::new();
    static GENERIC_ASSIGNMENT: OnceLock<Regex> = OnceLock::new();

    let private_key = PRIVATE_KEY.get_or_init(|| {
        Regex::new(r"-----BEGIN (?:RSA |EC |OPENSSH |PGP )?PRIVATE KEY-----").expect("regex")
    });
    if private_key.is_match(input) {
        return Some("private key material detected");
    }

    let token_shapes = TOKEN_SHAPES.get_or_init(|| {
        Regex::new(r"(?x)(sk-[A-Za-z0-9_-]{16,}|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{16,})").expect("regex")
    });
    if token_shapes.is_match(input) {
        return Some("token-shaped secret detected");
    }

    let generic = GENERIC_ASSIGNMENT.get_or_init(|| {
        Regex::new(r#"(?i)\b(?:api[_-]?key|access[_-]?token|secret[_-]?key|client[_-]?secret|password)\b\s*[:=]\s*['"]?[A-Za-z0-9/_+.=-]{12,}"#).expect("regex")
    });
    if generic.is_match(input) {
        return Some("secret assignment detected");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_registered_and_token_shaped_secrets_without_echoing_them() {
        let registry = RedactionRegistry::new();
        registry.register_secret("canary-secret-value");
        let err = ensure_no_secret_material("use canary-secret-value here", &registry)
            .expect_err("registered secret must be rejected");
        assert!(!err.to_string().contains("canary-secret-value"));

        let err = ensure_no_secret_material("token sk-1234567890abcdefgh", &registry)
            .expect_err("token shape must be rejected");
        assert!(!err.to_string().contains("sk-1234567890abcdefgh"));
    }

    #[test]
    fn classifies_registered_secret_as_redacted_not_blocked() {
        let registry = RedactionRegistry::new();
        registry.register_secret("canary-secret-value");
        let outcome = redact_and_classify("canary-secret-value", &registry);
        assert_eq!(outcome.status, RedactionStatus::Redacted);
        assert_eq!(outcome.text, "[REDACTED_SECRET]");
    }
}
