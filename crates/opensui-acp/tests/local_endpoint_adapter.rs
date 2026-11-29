use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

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
