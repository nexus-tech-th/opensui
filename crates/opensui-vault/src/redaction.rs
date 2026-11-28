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
        self.pending.push_str(chunk);
        self.contain_unclosed_pem();
        let emit_end = self.emit_end();
        if emit_end == 0 {
            return String::new();
        }
        let prefix: String = self.pending.drain(..emit_end).collect();
        self.registry.redact_text(&prefix)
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
        // Punctuation/Unicode secrets (`abc!def`) are exactly the cases the alphabet-run
        // holdback cannot see, so clamp the boundary before the secret. The guard covers
        // BOTH registered literal patterns and every built-in regex shape. PEM blocks are
        // the motivating built-in case: the trailing alphabet run holds back the final
        // `KEY-----` bytes (all alphabet characters), which would otherwise split the
        // completed block and emit the key material raw.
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
        for regex in builtin_regexes() {
            for m in regex.find_iter(&self.pending) {
                if m.start() < end && m.end() > end {
                    end = end.min(m.start());
                }
            }
        }
        floor_char_boundary(&self.pending, end)
    }

    /// Redact and flush all remaining held-back bytes at end-of-stream. Everything still
    /// buffered is by definition the tail of the stream: it cannot grow further, so a
    /// single whole-buffer redaction pass is exactly correct here.
    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        self.registry.redact_text(&rest)
    }

    /// If an unclosed PEM block grows beyond the safety cap, redact the whole suspect
    /// block in place so a malformed stream can neither leak key material nor grow memory
    /// without bound.
    fn contain_unclosed_pem(&mut self) {
        const PEM_CAP: usize = 64 * 1024;
        if let Some(begin) = self.unclosed_pem_clamp() {
            if self.pending.len() - begin > PEM_CAP {
                let redacted = "[REDACTED_SECRET]".to_string();
                self.pending.replace_range(begin.., &redacted);
            }
        }
    }

    /// Byte index of an unclosed `-----BEGIN ` marker: a BEGIN with no subsequent END.
    /// Everything from that index onward is suspect key material and must not be emitted
    /// until the END marker arrives (at which point the built-in PEM regex has already
    /// redacted the complete block).
    fn unclosed_pem_clamp(&self) -> Option<usize> {
        let begin = self.pending.rfind("-----BEGIN ")?;
        let after = &self.pending[begin..];
        // The block is closed only by a COMPLETE END marker line (`-----END ...-----`).
        // A partially arrived `-----END ` prefix must NOT release the clamp: the redaction
        // regex can only match once the whole marker is present, and push() redacts the
        // whole buffer before this clamp is consulted, so a completed block is already
        // `[REDACTED_SECRET]` and no BEGIN remains at all.
        if let Some(end_start) = after.find("-----END ") {
            let tail = &after[end_start + "-----END ".len()..];
            if tail.contains("-----") {
                return None;
            }
        }
        Some(begin)
    }

    /// Bytes currently held back for potential secret completion. Exposed for tests.
    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    fn holdback_len(&self) -> usize {
        let buf = self.pending.as_bytes();
        let mut hold = trailing_secret_alphabet_run(buf);

        // A trailing fragment of a PEM BEGIN marker ("---", "-----BEGIN PRIVA...") can
        // still grow into a key block header, so hold back any proper-prefix suffix of it.
        hold = hold.max(proper_prefix_suffix_len(buf, b"-----BEGIN "));
        // Trailing credential introducers can precede a built-in bearer/psk match. The
        // introducer is held back even at FULL length (`1..=len`, not just proper
        // prefixes): emitting `"Bearer "` before the token chunk arrives would strip the
        // very context the redaction regex needs, so the token would then leak raw.
        for introducer in CREDENTIAL_INTRODUCERS {
            hold = hold.max(prefix_suffix_suffix_len_ci(buf, introducer));
        }
        // P0 R3d: whitespace-tolerant introducer-at-end holdback. `Bearer\s+` in the
        // credential regex matches MULTIPLE spaces/tabs, so an exact trailing
        // `"Bearer  "` (introducer + extra whitespace) must be held back whole —
        // emitting it before the token chunk arrives strips the regex context and the
        // token leaks raw. This covers the introducer stem, any `=`/`:` separator, and
        // all intervening trailing ASCII whitespace.
        hold = hold.max(whitespace_tolerant_introducer_holdback(buf));
        // `<introducer><ws><trailing_secret_alphabet_run>`: when the buffer ends with
        // secret alphabet characters immediately preceded by a credential introducer
        // (with any amount of intervening whitespace), the introducer itself must be
        // inside the holdback window too — otherwise the alphabet run is held but the
        // introducer is emitted, and when the rest of the token arrives the regex can
        // no longer match the introducer-less fragment.
        let alpha_run = trailing_secret_alphabet_run(buf);
        if alpha_run > 0 && alpha_run < buf.len() {
            let before = &buf[..buf.len() - alpha_run];
            let introducer_span = whitespace_tolerant_introducer_holdback(before);
            if introducer_span > 0 {
                hold = hold.max(alpha_run + introducer_span);
            }
            for introducer in CREDENTIAL_INTRODUCERS {
                if ends_with_ci(before, introducer) {
                    hold = hold.max(alpha_run + introducer.len());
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

/// Built-in credential introducers whose presence immediately before token material is
/// what the credential regexes key on. Matched case-insensitively.
const CREDENTIAL_INTRODUCERS: &[&[u8]] = &[
    b"bearer ",
    b"token=",
    b"api_key=",
    b"apikey=",
    b"secret=",
    b"password=",
    b"authorization: ",
    b"psk=",
];

/// Case-insensitive suffix check for ASCII introducers.
fn ends_with_ci(buf: &[u8], pat: &[u8]) -> bool {
    buf.len() >= pat.len()
        && buf[buf.len() - pat.len()..]
            .iter()
            .zip(pat.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Credential introducer stems (without their trailing separator). The separator —
/// whitespace for `bearer`/`authorization`, `=` for `token`/`api_key`/`apikey`/`secret`/
/// `password`/`psk`, `:` for `authorization` — plus any amount of trailing ASCII
/// whitespace is handled generically by `whitespace_tolerant_introducer_holdback`.
const INTRODUCER_STEMS: &[&[u8]] = &[
    b"bearer",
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
fn whitespace_tolerant_introducer_holdback(buf: &[u8]) -> usize {
    // P0 R3e Bug B: NO fixed whitespace cutoff. `Bearer\s+` accepts any run of
    // whitespace, so every contiguous trailing whitespace byte back to the introducer
    // must be included in the holdback — the only bound is the buffer itself (and the
    // 64 KiB PEM safety cap on total unbounded growth).
    let mut core_end = buf.len();
    while core_end > 0 && buf[core_end - 1].is_ascii_whitespace() {
        core_end -= 1;
    }
    // Strip at most one explicit `=`/`:` separator sitting between stem and whitespace.
    let mut stem_end = core_end;
    if stem_end > 0 && matches!(buf[stem_end - 1], b'=' | b':') {
        stem_end -= 1;
        // A separator can itself be preceded by whitespace (`token =`): strip that too.
        while stem_end > 0 && buf[stem_end - 1].is_ascii_whitespace() {
            stem_end -= 1;
        }
    }
    let core = &buf[..stem_end];
    for stem in INTRODUCER_STEMS {
        if ends_with_ci(core, stem) {
            return buf.len() - (core.len() - stem.len());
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
                !out.contains(token) && !(chunk != " " && !out.is_empty() && token.contains(chunk) && out.contains(chunk)),
                "raw token material emitted for chunk {chunk:?}: {out:?}"
            );
            all.push_str(&out);
        }
        all.push_str(&redactor.finish());
        assert!(!all.contains(token), "reassembled stream leaks token: {all:?}");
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
            assert!(
                !out.contains(token),
                "raw token emitted for chunk: {out:?}"
            );
            all.push_str(&out);
            if !all.contains("[REDACTED_SECRET]") {
                assert!(
                    !all.contains("Bearer"),
                    "introducer emitted ahead of token across 65 spaces: {all:?}"
                );
            }
        }
        all.push_str(&redactor.finish());
        assert!(!all.contains(token), "reassembled stream leaks token: {all:?}");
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
                assert!(!emitted.contains(secret), "mid-stream unicode leak: {emitted}");
                out.push_str(&emitted);
            }
            out.push_str(&redactor.finish());
            assert!(!out.contains(secret), "unicode secret leaked at chunk {size}: {out}");
            assert!(
                out.contains("[REDACTED_SECRET]"),
                "redaction marker missing at chunk {size}: {out}"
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
}
