use serde_json::Value;

pub const SAS_REMINDER: &str = "Compare the verified SAS fingerprint shown by both devices after pairing; do not trust this device if they differ.";

/// Render only the safe pairing fields. In particular, never render `qr_uri`:
/// it embeds the one-time pairing PSK in its query string and is intended for a
/// QR encoder, not a terminal transcript.
pub fn render_pairing_offer(pair: &Value) -> String {
    let session_id = str_field(pair, "session_id", "unknown");
    let short_code = format_short_code(str_field(pair, "short_code", "unknown"));
    let expires_at = str_field(pair, "expires_at", "unknown");
    format!(
        "Session ID: {session_id}\nShort code: {short_code}\nExpires: {expires_at}\nSAS reminder: {SAS_REMINDER}"
    )
}

pub fn format_short_code(code: &str) -> String {
    let compact: String = code
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    if compact.len() == 12 {
        format!("{}-{}-{}", &compact[..4], &compact[4..8], &compact[8..])
    } else {
        code.to_string()
    }
}

pub fn str_field<'a>(value: &'a Value, key: &str, default: &'a str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or(default)
}

pub fn array_field<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

pub fn u64_field(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

pub fn f64_field(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

pub fn bool_field(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

pub fn inline_text(input: &str, max_chars: usize) -> String {
    let one_line = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max_chars {
        one_line
    } else {
        let mut out: String = one_line.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pairing_render_omits_psk_and_qr_uri() {
        let value = json!({
            "session_id": "pair-1",
            "short_code": "abcd1234efgh",
            "expires_at": "2026-01-01T00:00:00Z",
            "qr_uri": "opensui://pair?psk=secretmaterial",
            "sas_fingerprint": "pre-handshake-not-verified"
        });
        let rendered = render_pairing_offer(&value);
        assert!(rendered.contains("pair-1"));
        assert!(rendered.contains("ABCD-1234-EFGH"));
        assert!(!rendered.contains("psk="));
        assert!(!rendered.contains("secretmaterial"));
        assert!(!rendered.contains("opensui://pair"));
        assert!(!rendered.contains("pre-handshake-not-verified"));
    }
}
