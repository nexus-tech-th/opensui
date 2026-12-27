#![cfg(unix)]

#[path = "../src/test_support.rs"]
mod test_support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opensui_acp::ProviderAuthManager;
use opensui_protocol::{ProviderAuthMethod, ProviderAuthSessionStatus, ProviderAuthState};

fn write_executable(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    test_support::write_executable_file(&path, body, 0o755).unwrap();
    path.to_string_lossy().to_string()
}

async fn wait_for_session(
    manager: &ProviderAuthManager,
    session_id: &str,
    timeout: Duration,
    ready: impl Fn(&opensui_protocol::ProviderAuthSessionPublic) -> bool,
) -> opensui_protocol::ProviderAuthSessionPublic {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let session = manager
            .get_session(session_id)
            .await
            .expect("session exists");
        if ready(&session) {
            return session;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "session did not reach expected state: {session:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn login_session_extracts_url_device_code_callback_port_and_redacts_stdin_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let script = write_executable(
        tmp.path(),
        "claude",
        r#"#!/bin/sh
printf '%s\n' 'Please open https://auth.example.com/oauth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A45891%2Fcallback.'
printf '%s\n' 'Enter code ABCD-EFGH to continue'
IFS= read -r token
printf 'echoed token %s\n' "$token"
exit 0
"#,
    );
    let manager = ProviderAuthManager::new().with_command_override("claude-code", script);
    let session = manager
        .start_login_session(
            "pinst_test",
            "claude-code",
            ProviderAuthMethod::OAuthBrowser,
            None,
        )
        .await
        .unwrap();
    let awaiting = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.authorization_url.is_some() && s.device_code.is_some()
    })
    .await;
    assert_eq!(awaiting.status, ProviderAuthSessionStatus::AwaitingUser);
    assert_eq!(
        awaiting.authorization_url.as_deref(),
        Some("https://auth.example.com/oauth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A45891%2Fcallback")
    );
    assert_eq!(awaiting.device_code.as_deref(), Some("ABCD-EFGH"));
    assert_eq!(awaiting.callback_port, Some(45891));

    let secret = "manual-secret-token-1234567890";
    manager
        .submit_stdin_secret(&session.session_id, secret)
        .await
        .unwrap();
    let done = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.status == ProviderAuthSessionStatus::Completed
    })
    .await;
    let tail = done.output_tail.join("\n");
    assert!(tail.contains("[REDACTED_SECRET]"), "{tail}");
    assert!(!tail.contains(secret), "{tail}");
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_login_session_kills_entire_process_group() {
    let tmp = tempfile::tempdir().unwrap();
    let script = write_executable(
        tmp.path(),
        "codex",
        r#"#!/bin/sh
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
sh -c 'sleep 30' &
echo $! > "$DIR/child.pid"
printf '%s\n' 'Open https://auth.example.com/login'
cat >/dev/null
"#,
    );
    let manager = ProviderAuthManager::new().with_command_override("codex", script);
    let session = manager
        .start_login_session(
            "pinst_cancel",
            "codex",
            ProviderAuthMethod::OAuthBrowser,
            None,
        )
        .await
        .unwrap();
    wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        !s.output_tail.is_empty()
    })
    .await;
    let child_pid: i32 = std::fs::read_to_string(tmp.path().join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        unsafe { libc::kill(child_pid, 0) },
        0,
        "child helper should start alive"
    );
    assert!(manager.cancel_session(&session.session_id).await.unwrap());

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let alive = unsafe { libc::kill(child_pid, 0) } == 0;
        if !alive {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child process survived process-group cancellation"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn probe_parses_claude_json_and_vault_api_key_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let script = write_executable(
        tmp.path(),
        "claude",
        r#"#!/bin/sh
printf '%s\n' '{"loggedIn":true,"email":"dev@example.com","orgName":"OpenSUI","authMethod":"oauth"}'
"#,
    );
    let manager = ProviderAuthManager::new().with_command_override("claude-code", script);
    let outcome = manager.probe_provider("claude-code", false, None).await;
    assert_eq!(outcome.auth_state, ProviderAuthState::SignedIn);
    assert_eq!(
        outcome.account_label.as_deref(),
        Some("dev@example.com / OpenSUI / oauth")
    );
    assert!(outcome.binary_available);

    let signed_out = write_executable(
        tmp.path(),
        "claude-out",
        r#"#!/bin/sh
printf '%s\n' '{"loggedIn":false}'
"#,
    );
    let manager = ProviderAuthManager::new().with_command_override("claude-code", signed_out);
    let outcome = manager.probe_provider("claude-code", true, None).await;
    assert_eq!(outcome.auth_state, ProviderAuthState::SignedIn);
    assert_eq!(outcome.account_label.as_deref(), Some("Vault API Key"));
}

fn start_models_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread_requests = Arc::clone(&requests);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let mut request = Vec::new();
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            thread_requests
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).to_string());
            let body = r#"{"data":[{"id":"qwen-local"},{"id":"deepseek-local"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            ).unwrap();
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), requests)
}

#[tokio::test]
async fn local_probe_discovers_models_and_sends_bearer_without_leaking_it() {
    let (base_url, requests) = start_models_server();
    let key = "local-secret-key-1234567890";
    let outcome = ProviderAuthManager::new()
        .probe_provider_with_api_key("local", false, Some(&base_url), Some(key))
        .await;
    assert_eq!(outcome.auth_state, ProviderAuthState::SignedIn);
    assert_eq!(
        outcome.discovered_models,
        vec!["qwen-local", "deepseek-local"]
    );
    let request = requests.lock().unwrap().join("\n");
    assert!(request.contains("GET /v1/models"), "{request}");
    assert!(
        request
            .to_ascii_lowercase()
            .contains(&format!("authorization: bearer {key}")),
        "{request}"
    );
    assert!(outcome.error.is_none());
}

#[tokio::test]
async fn antigravity_login_no_browser_flushes_prompt_accepts_callback_url_redacts_and_probes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("managed-home");
    std::fs::create_dir_all(&home).unwrap();
    let script = write_executable(
        tmp.path(),
        "antigravity",
        r#"#!/bin/sh
if [ "$1" = "login" ] && [ "$2" = "--no-browser" ]; then
  printf 'Open this URL in a browser to sign in with Google:\n\n'
  printf '  https://accounts.google.com/o/oauth2/auth?client_id=abc&redirect_uri=https%%3A%%2F%%2Fantigravity.google%%2Foauth-callback&response_type=code\n\n'
  printf 'Paste the authorization code (or full callback URL) and press Enter: '
  IFS= read -r input
  extracted=$(printf '%s' "$input" | sed 's/.*code=\([^&]*\).*/\1/')
  printf '\nExchanged code %s\n' "$extracted"
  mkdir -p "$HOME/.gemini/antigravity-cli"
  printf '{"access_token":"ya29.fake_token_1234567890"}\n' > "$HOME/.gemini/antigravity-cli/antigravity-oauth-token"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "--status" ]; then
  if [ -f "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" ]; then
    printf 'Signed in as dev@antigravity.example\n'
    exit 0
  fi
  printf 'Not signed in\n'
  exit 1
fi
exit 64
"#,
    );
    let program_path = Path::new(&script);
    let manager = ProviderAuthManager::new();

    // Signed out before login
    let before = manager
        .probe_provider_with_home_and_program(
            "acp:antigravity-acp",
            false,
            None,
            None,
            Some(&home),
            Some(program_path),
        )
        .await;
    assert_eq!(before.auth_state, ProviderAuthState::SignedOut);
    assert!(before.binary_available);

    // Start login with explicit program_override (no global override needed)
    let session = manager
        .start_login_session_with_home_and_program(
            "pinst_ag",
            "acp:antigravity-acp",
            ProviderAuthMethod::CliHosted,
            None,
            Some(&home),
            Some(program_path),
        )
        .await
        .unwrap();
    let awaiting = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.authorization_url.is_some() && s.status == ProviderAuthSessionStatus::AwaitingUser
    })
    .await;
    assert_eq!(awaiting.status, ProviderAuthSessionStatus::AwaitingUser);
    assert_eq!(awaiting.callback_port, None);
    assert!(awaiting
        .authorization_url
        .as_deref()
        .unwrap()
        .contains("redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback"));

    // Submit full remote callback URL; both URL and extracted code must be scrubbed.
    let callback_url =
        "https://antigravity.google/oauth-callback?code=SECRET_123456&state=state_abcdef";
    manager
        .submit_stdin_secret(&session.session_id, callback_url)
        .await
        .unwrap();
    let done = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.status == ProviderAuthSessionStatus::Completed
    })
    .await;
    let tail = done.output_tail.join("\n");
    assert!(
        tail.contains("Paste the authorization code"),
        "expected prompt line in completed tail: {tail}"
    );
    assert!(!tail.contains("SECRET_123456"), "code leaked: {tail}");
    assert!(!tail.contains(callback_url), "callback url leaked: {tail}");
    assert!(tail.contains("[REDACTED_SECRET]"), "{tail}");

    // Signed in after login writes token inside managed HOME
    let after = manager
        .probe_provider_with_home_and_program(
            "acp:antigravity-acp",
            false,
            None,
            None,
            Some(&home),
            Some(program_path),
        )
        .await;
    assert_eq!(after.auth_state, ProviderAuthState::SignedIn);
    assert_eq!(
        after.account_label.as_deref(),
        Some("dev@antigravity.example")
    );
}

#[tokio::test]
async fn slow_split_secret_and_oauth_url_are_not_truncated_across_idle_pause() {
    let tmp = tempfile::tempdir().unwrap();
    let script = write_executable(
        tmp.path(),
        "antigravity",
        r#"#!/bin/sh
printf 'Open https://auth.example.com/oauth?client_id=abc&redirect_uri=http%%3A%%2F%%2F127.0.0.1%%3A'
sleep 0.35
printf '45891%%2Fcallback\n'
printf 'Paste the authorization code: '
IFS= read -r secret
first=$(printf '%s' "$secret" | cut -c1-12)
rest=$(printf '%s' "$secret" | cut -c13-)
printf 'echoed %s' "$first"
sleep 0.35
printf '%s\n' "$rest"
exit 0
"#,
    );
    let manager = ProviderAuthManager::new();
    let session = manager
        .start_login_session_with_home_and_program(
            "pinst_split",
            "acp:antigravity-acp",
            ProviderAuthMethod::CliHosted,
            None,
            None,
            Some(Path::new(&script)),
        )
        .await
        .unwrap();

    let awaiting = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.authorization_url.is_some() && s.status == ProviderAuthSessionStatus::AwaitingUser
    })
    .await;
    assert_eq!(
        awaiting.authorization_url.as_deref(),
        Some("https://auth.example.com/oauth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A45891%2Fcallback")
    );
    assert_eq!(awaiting.callback_port, Some(45891));

    let secret = "split_secret_9876543210";
    manager
        .submit_stdin_secret(&session.session_id, secret)
        .await
        .unwrap();
    let done = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.status == ProviderAuthSessionStatus::Completed
    })
    .await;
    let tail = done.output_tail.join("\n");
    assert!(tail.contains("[REDACTED_SECRET]"), "{tail}");
    assert!(!tail.contains(secret), "full secret leaked: {tail}");
    assert!(
        !tail.contains("split_secret"),
        "secret prefix leaked: {tail}"
    );
    assert!(!tail.contains("9876543210"), "secret suffix leaked: {tail}");
}

#[tokio::test]
async fn antigravity_probe_marks_expired_and_redacts_auth_file_tokens_from_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("managed-home");
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    let token_val = "ya29.expired_canary_token_55667788";
    std::fs::write(
        home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
        format!(r#"{{"access_token":"{token_val}"}}"#),
    )
    .unwrap();
    let script = write_executable(
        tmp.path(),
        "antigravity",
        &format!("#!/bin/sh\nprintf 'token expired: {token_val}\\n' >&2\nexit 1\n"),
    );
    let outcome = ProviderAuthManager::new()
        .probe_provider_with_home_and_program(
            "acp:antigravity-acp",
            false,
            None,
            None,
            Some(&home),
            Some(Path::new(&script)),
        )
        .await;
    assert_eq!(outcome.auth_state, ProviderAuthState::Expired);
    let err = outcome.error.unwrap_or_default();
    assert!(!err.contains(token_val), "stderr leaked auth token: {err}");
    assert!(err.contains("[REDACTED_SECRET]"), "{err}");
}

#[tokio::test]
async fn failed_login_surfaces_redacted_cli_error_without_double_status_phrase() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("managed-home");
    std::fs::create_dir_all(&home).unwrap();
    let script = write_executable(
        tmp.path(),
        "antigravity",
        r#"#!/bin/sh
printf 'Open this URL in a browser to sign in with Google:\n'
printf '  https://accounts.google.com/o/oauth2/auth?client_id=abc&response_type=code\n'
printf 'Paste the authorization code (or full callback URL) and press Enter: '
IFS= read -r code
printf 'W1227 composite_token_storage.go:905] Failed to load stored token from keyring, falling back to file\n' >&2
printf 'Error: token exchange failed: oauth2: "invalid_grant" for %s\n' "$code" >&2
exit 1
"#,
    );
    let manager = ProviderAuthManager::new();
    let session = manager
        .start_login_session_with_home_and_program(
            "pinst_fail",
            "acp:antigravity-acp",
            ProviderAuthMethod::CliHosted,
            None,
            Some(&home),
            Some(Path::new(&script)),
        )
        .await
        .unwrap();
    let _awaiting = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.status == ProviderAuthSessionStatus::AwaitingUser && s.authorization_url.is_some()
    })
    .await;

    let pasted_code = "4/0A_super_secret_invalid_code_998877";
    manager
        .submit_stdin_secret(&session.session_id, &format!("  {pasted_code}  "))
        .await
        .unwrap();
    let failed = wait_for_session(&manager, &session.session_id, Duration::from_secs(3), |s| {
        s.status == ProviderAuthSessionStatus::Failed
    })
    .await;
    let err = failed.error.expect("failed login must include error");
    assert!(
        err.contains("token exchange failed") && err.contains("(exit code 1)"),
        "expected redacted CLI error + clean exit code, got: {err}"
    );
    assert!(
        !err.contains("status exit status"),
        "must not duplicate status wording: {err}"
    );
    assert!(
        !err.contains(pasted_code),
        "error leaked pasted code: {err}"
    );
}
