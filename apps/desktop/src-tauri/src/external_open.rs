use std::process::{Command, Stdio};
use url::Url;

const MAX_EXTERNAL_URL_BYTES: usize = 4096;

pub fn validate_external_url(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_EXTERNAL_URL_BYTES {
        return Err(format!(
            "external URL is too long: {} bytes exceeds the {MAX_EXTERNAL_URL_BYTES} byte limit",
            raw.len()
        ));
    }
    if raw.chars().any(|character| character.is_ascii_control()) {
        return Err("external URL must not contain ASCII control characters".to_owned());
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("external URL must not be empty".to_owned());
    }
    if trimmed.starts_with('-') {
        return Err("external URL must not start with `-`".to_owned());
    }

    let parsed =
        Url::parse(trimmed).map_err(|error| format!("external URL is invalid: {error}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("external URL must not contain embedded credentials".to_owned());
    }

    match parsed.scheme() {
        "https" => match parsed.host_str() {
            Some(host) if !host.is_empty() => {}
            _ => return Err("https external URL must include a non-empty host".to_owned()),
        },
        "http" => match parsed.host_str() {
            Some("localhost" | "127.0.0.1" | "[::1]") => {}
            Some(host) => {
                return Err(format!(
                    "plain http external URL host `{host}` is not loopback; only localhost, 127.0.0.1, or [::1] are allowed"
                ));
            }
            None => {
                return Err("plain http external URL must include a loopback host".to_owned());
            }
        },
        scheme => {
            return Err(format!(
                "external URL scheme `{scheme}` is not allowed; use https or loopback http"
            ));
        }
    }

    Ok(parsed.as_str().to_owned())
}

#[cfg(target_os = "macos")]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    ("open", vec![validated_url.to_owned()])
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    ("xdg-open", vec![validated_url.to_owned()])
}

#[cfg(windows)]
pub fn build_open_command_spec(validated_url: &str) -> (&'static str, Vec<String>) {
    (
        "rundll32",
        vec![
            "url.dll,FileProtocolHandler".to_owned(),
            validated_url.to_owned(),
        ],
    )
}

pub fn open_external_url_blocking(raw: &str) -> Result<(), String> {
    let validated_url = validate_external_url(raw)?;
    let (program, args) = build_open_command_spec(&validated_url);
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to launch system browser opener `{program}`: {error}"))?;

    std::thread::spawn(move || match child.wait() {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("system browser opener `{program}` exited unsuccessfully: {status}");
        }
        Err(error) => {
            eprintln!("failed to reap system browser opener `{program}`: {error}");
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rejected(raw: &str, expected: &str) {
        let error = validate_external_url(raw).expect_err("URL must be rejected");
        assert!(
            error.contains(expected),
            "error `{error}` should contain `{expected}`"
        );
    }

    #[test]
    fn https_oauth_url_with_ampersand_query_is_accepted() {
        let raw = "https://example.com/oauth?a=1&b=2";
        assert_eq!(validate_external_url(raw), Ok(raw.to_owned()));
    }

    #[test]
    fn surrounding_whitespace_is_trimmed_before_validation() {
        assert_eq!(
            validate_external_url("  https://example.com/docs  "),
            Ok("https://example.com/docs".to_owned())
        );
    }

    #[test]
    fn loopback_http_urls_are_accepted() {
        for raw in [
            "http://127.0.0.1:4747/chat",
            "http://localhost:8080/callback?code=abc",
            "http://[::1]:4747/",
        ] {
            assert_eq!(validate_external_url(raw), Ok(raw.to_owned()));
        }
    }

    #[test]
    fn plain_http_to_a_non_loopback_host_is_rejected() {
        assert_rejected("http://example.com", "not loopback");
        assert_rejected("http://127.0.0.2:4747/", "not loopback");
    }

    #[test]
    fn unsafe_and_non_browser_schemes_are_rejected() {
        for raw in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "ssh://host",
            "ftp://example.com/file",
            "mailto:user@example.com",
            "custom://example.com",
        ] {
            assert_rejected(raw, "scheme");
        }
    }

    #[test]
    fn embedded_credentials_are_rejected_even_for_allowed_schemes() {
        assert_rejected("https://user:pass@example.com", "credentials");
        assert_rejected("https://user@example.com", "credentials");
        assert_rejected("http://user:pass@127.0.0.1:4747/", "credentials");
    }

    #[test]
    fn ascii_control_characters_are_rejected_before_trimming() {
        for raw in [
            "https://example.com/\n",
            "https://example.com/\r",
            "https://example.com/\0path",
            "\thttps://example.com/",
            "https://example.com/\u{000b}",
            "https://example.com/\u{007f}",
        ] {
            assert_rejected(raw, "control characters");
        }
    }

    #[test]
    fn empty_oversized_and_flag_like_urls_are_rejected() {
        assert_rejected("", "empty");
        assert_rejected("   ", "empty");
        assert_rejected("-https://example.com/", "must not start with `-`");

        let oversized = format!("https://example.com/{}", "a".repeat(MAX_EXTERNAL_URL_BYTES));
        assert!(oversized.len() > MAX_EXTERNAL_URL_BYTES);
        assert_rejected(&oversized, "too long");
    }

    #[test]
    fn opener_command_passes_ampersand_query_as_one_argument_without_shell() {
        let url = validate_external_url("https://example.com/oauth?client_id=x&state=y")
            .expect("OAuth URL is valid");
        let (program, args) = build_open_command_spec(&url);

        #[cfg(target_os = "macos")]
        {
            assert_eq!(program, "open");
            assert_eq!(args, vec![url.clone()]);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assert_eq!(program, "xdg-open");
            assert_eq!(args, vec![url.clone()]);
        }
        #[cfg(windows)]
        {
            assert_eq!(program, "rundll32");
            assert_eq!(
                args,
                vec!["url.dll,FileProtocolHandler".to_owned(), url.clone()]
            );
        }

        assert_eq!(args.last(), Some(&url));
        assert!(!args.iter().any(|argument| matches!(
            argument.as_str(),
            "cmd" | "cmd.exe" | "/C" | "start" | "sh" | "-c"
        )));
    }

    #[test]
    fn blocking_open_rejects_unsafe_urls_before_spawning_an_opener() {
        let error = open_external_url_blocking("javascript:alert(1)")
            .expect_err("unsafe schemes never reach the OS opener");
        assert!(error.contains("scheme"));
    }
}
