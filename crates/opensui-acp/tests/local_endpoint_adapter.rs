use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opensui_acp::{LocalOpenAiAdapter, ProviderAdapter, ProviderTurnRequest};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier};
use opensui_vault::RedactionRegistry;

fn request(endpoint_url: Option<String>) -> ProviderTurnRequest {
    let workspace = tempfile::tempdir().unwrap();
    let workspace = workspace.keep();
    let mut secret_env = BTreeMap::new();
    secret_env.insert("LOCAL_API_KEY".into(), "local-secret-key-1234567890".into());
    ProviderTurnRequest {
        thread_id: "thr".into(),
        agent_id: "agt".into(),
        provider: "local".into(),
        model: "qwen-local".into(),
        reasoning_effort: "medium".into(),
        endpoint_url,
        working_dir: workspace,
        system_instructions: "system".into(),
        profile: RuntimeInstructionsProfile::Worker,
        resume_session_id: None,
        portable_handoff: None,
        turn_context_deltas: vec![],
        prompt: "hello".into(),
        mcp_endpoint_url: None,
        mcp_session_token: None,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        sandbox_tier: SandboxTier::Tier0LocalTrusted,
        redaction: RedactionRegistry::new(),
        secret_env,
        allow_host_auth_files: true,
        managed_credential_root: None,
        on_delta: None,
    }
}

fn start_sse_server() -> (String, Arc<Mutex<Vec<String>>>) {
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
                    // This test sends no meaningful streaming response body considerations; the
                    // JSON POST body follows the headers and may already be in `request`.
                    let text = String::from_utf8_lossy(&request);
                    if text
                        .find("\r\n\r\n")
                        .is_some_and(|idx| request.len() > idx + 4)
                    {
                        break;
                    }
                }
                if request.len() > 32_000 {
                    break;
                }
            }
            thread_requests
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).to_string());
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"hello local\"}}]}\n\n",
                "data: {\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\n\n",
                "data: [DONE]\n\n"
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(), body
            ).unwrap();
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), requests)
}

#[tokio::test]
async fn local_adapter_uses_validated_instance_endpoint_and_redacted_bearer_auth() {
    let (base_url, requests) = start_sse_server();
    let response = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
        .execute_turn(request(Some(base_url.clone())))
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "hello local");
    assert_eq!(response.usage.uncached_input_tokens, 7);
    assert_eq!(response.usage.output_tokens, 3);
    assert_eq!(response.metadata["base_url"], serde_json::json!(base_url));
    let captured = requests.lock().unwrap().join("\n");
    assert!(
        captured.starts_with("POST /v1/chat/completions"),
        "{captured}"
    );
    assert!(captured
        .to_ascii_lowercase()
        .contains("authorization: bearer local-secret-key-1234567890"));
}

#[tokio::test]
async fn local_adapter_rejects_invalid_endpoint_schemes_and_userinfo_without_echoing_url() {
    for endpoint in ["file:///etc/passwd", "https://user:password@example.com/v1"] {
        let err = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
            .execute_turn(request(Some(endpoint.into())))
            .await
            .unwrap_err()
            .to_string();
        assert!(!err.contains(endpoint), "{err}");
    }
}

fn start_fixed_response_server(status_line: &str, body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let status_line = status_line.to_string();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            write!(
                stream,
                "HTTP/1.1 {status_line}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

#[tokio::test]
async fn local_adapter_disables_redirects_so_bearer_prompts_cannot_be_forwarded() {
    let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let target_port = target_listener.local_addr().unwrap().port();
    let target_hits = Arc::new(Mutex::new(0usize));
    let hits_thread = Arc::clone(&target_hits);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = target_listener.accept() {
            *hits_thread.lock().unwrap() += 1;
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            )
            .unwrap();
        }
    });
    let redirect = start_fixed_response_server("307 Temporary Redirect", String::new());
    // Rewriting the port in the test URL keeps the malicious redirect target loopback-only
    // while still proving the adapter never follows it.
    let redirect_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect_port = redirect_listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = redirect_listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            write!(
                stream,
                "HTTP/1.1 307 Temporary Redirect\r\nlocation: http://127.0.0.1:{target_port}/v1/chat/completions\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            )
            .unwrap();
        }
    });
    let _unused = redirect;
    let err = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
        .execute_turn(request(Some(format!(
            "http://127.0.0.1:{redirect_port}/v1"
        ))))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("307"), "{err}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        *target_hits.lock().unwrap(),
        0,
        "redirect target must never be contacted"
    );
}

#[tokio::test]
async fn local_adapter_discards_oversized_sse_line_and_parses_following_line() {
    let oversized = "x".repeat(300 * 1024);
    let body = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{oversized}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"survived\"}}}}]}}\n\ndata: [DONE]\n\n"
    );
    let base = start_fixed_response_server("200 OK", body);
    let response = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
        .execute_turn(request(Some(base)))
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "survived");
}

#[tokio::test]
async fn local_adapter_rejects_nat64_and_6to4_embedded_metadata_addresses() {
    for forbidden in [
        "http://[64:ff9b::169.254.169.254]/v1",
        "http://[64:ff9b:1::169.254.169.254]/v1",
        "http://[64:ff9b:1:a9fe:a9:fe00:808:808]/v1",
        "http://[::ffff:0:169.254.169.254]/v1",
        "http://[2002:a9fe:a9fe::1]/v1",
    ] {
        let err = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
            .execute_turn(request(Some(forbidden.into())))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("forbidden"),
            "expected forbidden error for {forbidden}, got: {err}"
        );
    }
}

#[tokio::test]
async fn local_adapter_ignores_http_proxy_environment_so_dns_pinning_holds() {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let proxy_hits = Arc::new(Mutex::new(0usize));
    let proxy_hits_thread = Arc::clone(&proxy_hits);
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = proxy_listener.accept() {
            *proxy_hits_thread.lock().unwrap() += 1;
            let _ = write!(
                stream,
                "HTTP/1.1 500 Proxy Trap\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
        }
    });
    struct EnvRestore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.0 {
                Some(prev) => std::env::set_var("HTTP_PROXY", prev),
                None => std::env::remove_var("HTTP_PROXY"),
            }
            match &self.1 {
                Some(prev) => std::env::set_var("ALL_PROXY", prev),
                None => std::env::remove_var("ALL_PROXY"),
            }
        }
    }
    let _restore = EnvRestore(
        std::env::var_os("HTTP_PROXY"),
        std::env::var_os("ALL_PROXY"),
    );
    let proxy_url = format!("http://127.0.0.1:{proxy_port}");
    std::env::set_var("HTTP_PROXY", &proxy_url);
    std::env::set_var("ALL_PROXY", &proxy_url);

    let body =
        "data: {\"choices\":[{\"delta\":{\"content\":\"direct-pinned\"}}]}\n\ndata: [DONE]\n\n"
            .to_string();
    let base = start_fixed_response_server("200 OK", body);
    let response = LocalOpenAiAdapter::with_base_url("http://127.0.0.1:1/unused")
        .execute_turn(request(Some(base)))
        .await
        .unwrap();
    assert_eq!(response.assistant_text, "direct-pinned");
    assert_eq!(
        *proxy_hits.lock().unwrap(),
        0,
        "HTTP_PROXY/ALL_PROXY must never receive pinned endpoint traffic"
    );
}
