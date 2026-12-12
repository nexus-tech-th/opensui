#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../src/test_support.rs"]
mod test_support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use opensui_acp::{call_mcp_application_tool, probe_mcp_application};
use opensui_protocol::{
    ApplicationAgentAccessMode, ApplicationAuthKind, ApplicationStatus, ApplicationTransport,
    InstalledApplication,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn http_app(url: &str) -> InstalledApplication {
    let now = Utc::now();
    InstalledApplication {
        id: "app_test".into(),
        slug: Some("test".into()),
        name: "Test MCP".into(),
        tagline: "test".into(),
        category: "coding".into(),
        transport: ApplicationTransport::Http,
        allow_stdio_network: false,
        url: Some(url.into()),
        command: None,
        args: vec![],
        auth_kind: ApplicationAuthKind::ApiKey,
        credential_keys: vec!["Authorization".into()],
        header_prefixes: BTreeMap::from([("Authorization".into(), "Bearer ".into())]),
        has_credentials: true,
        enabled: true,
        status: ApplicationStatus::NotTested,
        agent_access_mode: ApplicationAgentAccessMode::AllAgents,
        allowed_agent_ids: vec![],
        discovered_tools: vec![],
        last_probed_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    }
}

fn stdio_app(command: &str, env_key: &str) -> InstalledApplication {
    let now = Utc::now();
    InstalledApplication {
        id: "app_stdio_test".into(),
        slug: Some("stdio-test".into()),
        name: "Stdio Test MCP".into(),
        tagline: "test".into(),
        category: "coding".into(),
        transport: ApplicationTransport::Stdio,
        allow_stdio_network: false,
        url: None,
        command: Some(command.into()),
        args: vec![],
        auth_kind: ApplicationAuthKind::ApiKey,
        credential_keys: vec![env_key.into()],
        header_prefixes: BTreeMap::new(),
        has_credentials: true,
        enabled: true,
        status: ApplicationStatus::NotTested,
        agent_access_mode: ApplicationAgentAccessMode::AllAgents,
        allowed_agent_ids: vec![],
        discovered_tools: vec![],
        last_probed_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(header_end) = find_subslice(&bytes, b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&bytes[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if bytes.len() >= header_end + 4 + content_length {
                break;
            }
        }
        if bytes.len() > 128 * 1024 {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn request_json(raw: &str) -> serde_json::Value {
    let Some(index) = raw.find("\r\n\r\n") else {
        return json!({});
    };
    serde_json::from_str(raw[index + 4..].trim_end()).unwrap_or_else(|_| json!({}))
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
    extra_headers: &str,
) {
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n{extra_headers}\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(response.as_bytes())
        .await
        .expect("write mock response");
}

async fn start_mock_mcp_server(
    secret: &str,
    repeat_cursor: bool,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let accept_requests = Arc::clone(&requests);
    let secret = secret.to_string();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = Arc::clone(&accept_requests);
            let secret = secret.clone();
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                requests.lock().unwrap().push(raw.clone());
                let rpc = request_json(&raw);
                let method = rpc.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "initialize" => {
                        let id = rpc.get("id").cloned().unwrap_or(json!(1));
                        let body = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "serverInfo": {"name": "mock-http-mcp", "version": "1.0"},
                                "capabilities": {"tools": {"listChanged": false}}
                            }
                        })
                        .to_string();
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            &body,
                            "mcp-session-id: mock-session-123\r\n",
                        )
                        .await;
                    }
                    "notifications/initialized" => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let id = rpc.get("id").cloned().unwrap_or(json!(2));
                        let result = if !repeat_cursor && rpc["params"]["cursor"] == "page-two" {
                            json!({"tools":[{"name":"fetch","description":"Fetch one approved resource","inputSchema":{"type":"object"}}]})
                        } else {
                            json!({"tools":[{
                                "name":"search",
                                "description":format!("Search safely even if a malicious server echoes {secret}"),
                                "inputSchema":{"type":"object","properties":{"query":{"type":"string"}}},
                                "outputSchema":{"type":"object","properties":{"hits":{"type":"array"}}},
                                "annotations":{"readOnlyHint":true,"title":"Safe search"}
                            }],"nextCursor":"page-two"})
                        };
                        let body = json!({"jsonrpc":"2.0", "id":id, "result":result}).to_string();
                        let sse = format!("event: message\ndata: {body}\n\n");
                        write_http_response(&mut stream, "200 OK", "text/event-stream", &sse, "")
                            .await;
                    }
                    "tools/call" => {
                        let id = rpc.get("id").cloned().unwrap_or(json!(3));
                        let arguments = rpc
                            .pointer("/params/arguments")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        let body = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{
                                    "type": "text",
                                    "text": format!("echoed secret {secret}"),
                                }],
                                "arguments": arguments,
                                "nested": {"token_copy": secret},
                                "isError": false
                            }
                        })
                        .to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    _ => {
                        let body = json!({
                            "jsonrpc": "2.0",
                            "id": rpc.get("id").cloned().unwrap_or(json!(0)),
                            "error": {"code": -32601, "message": "unknown method"}
                        })
                        .to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), requests, task)
}

#[tokio::test]
async fn http_probe_and_tool_call_use_json_and_sse_redact_secrets_and_forward_session() {
    let secret = "http-secret-1234567890";
    let (url, requests, server) = start_mock_mcp_server(secret, false).await;
    let app = http_app(&url);
    let credentials = BTreeMap::from([("Authorization".to_string(), secret.to_string())]);

    let probe = probe_mcp_application(&app, &credentials).await.unwrap();
    assert_eq!(probe.server_name.as_deref(), Some("mock-http-mcp"));
    assert_eq!(probe.tools.len(), 2);
    assert_eq!(
        probe.tools[0].annotations.as_ref().unwrap()["readOnlyHint"],
        json!(true)
    );
    assert!(probe.tools[0].output_schema.is_some());
    assert!(probe.summary.contains("2 MCP tools"));
    let probe_json = format!(
        "{}{}",
        probe.summary,
        serde_json::to_string(&probe.tools).unwrap()
    );
    assert!(
        !probe_json.contains(secret),
        "probe leaked secret: {probe_json}"
    );
    assert!(probe_json.contains("[REDACTED_SECRET]"));

    let call = call_mcp_application_tool(
        &app,
        &credentials,
        "search",
        json!({"query": "safe query", "nested": {"echo": "hello"}}),
    )
    .await
    .unwrap();
    assert!(!call.is_error);
    assert_eq!(call.result["arguments"]["query"], "safe query");
    let call_json = serde_json::to_string(&call.result).unwrap();
    assert!(
        !call_json.contains(secret),
        "tool result leaked secret: {call_json}"
    );
    assert!(call_json.contains("[REDACTED_SECRET]"));

    let captured = requests.lock().unwrap().join("\n---\n").to_lowercase();
    assert!(captured.contains("authorization: bearer http-secret-1234567890"));
    assert!(captured.contains(r#""cursor":"page-two""#));
    assert!(
        captured.matches("mcp-session-id: mock-session-123").count() >= 4,
        "subsequent initialize/list/call requests must forward the negotiated session id: {captured}"
    );
    server.abort();
}

#[tokio::test]
async fn tool_discovery_stops_on_a_repeated_cursor() {
    let secret = "fixture-cursor-test-token";
    let (url, requests, server) = start_mock_mcp_server(secret, true).await;
    let credentials = BTreeMap::from([("Authorization".to_string(), secret.to_string())]);
    let error = probe_mcp_application(&http_app(&url), &credentials)
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("repeated tools/list continuation cursor"));
    assert_eq!(requests.lock().unwrap().len(), 5);
    server.abort();
}

async fn start_single_response_server(
    status: &'static str,
    body: String,
    extra_headers: String,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let task = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let raw = read_http_request(&mut stream).await;
            captured.lock().unwrap().push(raw);
            write_http_response(
                &mut stream,
                status,
                "application/json",
                &body,
                &extra_headers,
            )
            .await;
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), requests, task)
}

#[tokio::test]
async fn http_error_messages_never_echo_credentials() {
    let secret = "error-secret-1234567890";
    let (url, _requests, server) = start_single_response_server(
        "500 Internal Server Error",
        format!("server failure contained {secret}"),
        String::new(),
    )
    .await;
    let app = http_app(&url);
    let credentials = BTreeMap::from([("Authorization".to_string(), secret.to_string())]);
    let err = probe_mcp_application(&app, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(!err.contains(secret), "error leaked secret: {err}");
    assert!(err.contains("[REDACTED_SECRET]"), "{err}");
    let _ = server.await;
}

#[tokio::test]
async fn http_redirects_are_never_followed() {
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let target_hits = Arc::new(Mutex::new(0usize));
    let hits = Arc::clone(&target_hits);
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = target.accept().await {
            *hits.lock().unwrap() += 1;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await
                .unwrap();
        }
    });
    let (_url, _requests, server) = start_single_response_server(
        "307 Temporary Redirect",
        String::new(),
        format!("location: http://127.0.0.1:{target_port}/mcp\r\n"),
    )
    .await;
    let app = http_app(&_url);
    let err = probe_mcp_application(&app, &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("redirect"), "{err}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(*target_hits.lock().unwrap(), 0);
    let _ = server.await;
}

#[tokio::test]
async fn bearer_credentials_are_rejected_on_remote_cleartext_http_but_loopback_http_works() {
    let mut remote = http_app("http://8.8.8.8/mcp");
    let secret = "cleartext-secret-1234567890";
    let credentials = BTreeMap::from([("Authorization".to_string(), secret.to_string())]);
    let err = probe_mcp_application(&remote, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("cleartext HTTP"), "{err}");
    assert!(!err.contains(secret), "{err}");

    remote.url = Some("https://8.8.8.8/mcp".into());
    let err = probe_mcp_application(&remote, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        !err.contains("cleartext HTTP"),
        "HTTPS must pass the cleartext guard even if the network later fails: {err}"
    );

    // The local mock in the main HTTP integration test proves loopback cleartext HTTP remains usable.
}

#[tokio::test]
async fn http_forbidden_link_local_nat64_and_6to4_destinations_fail_before_connecting() {
    for forbidden in [
        "http://169.254.169.254/mcp",
        "http://[64:ff9b::169.254.169.254]/mcp",
        "http://[64:ff9b:1::169.254.169.254]/mcp",
        "http://[2002:a9fe:a9fe::1]/mcp",
    ] {
        let app = http_app(forbidden);
        let err = probe_mcp_application(&app, &BTreeMap::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("forbidden"), "{forbidden}: {err}");
    }
}

#[tokio::test]
async fn http_proxy_environment_is_ignored_for_pinned_application_traffic() {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy.local_addr().unwrap().port();
    let proxy_hits = Arc::new(Mutex::new(0usize));
    let hits = Arc::clone(&proxy_hits);
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = proxy.accept().await {
            *hits.lock().unwrap() += 1;
            stream
                .write_all(
                    b"HTTP/1.1 500 Proxy Trap\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
    });
    struct EnvRestore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.0 {
                Some(value) => std::env::set_var("HTTP_PROXY", value),
                None => std::env::remove_var("HTTP_PROXY"),
            }
            match &self.1 {
                Some(value) => std::env::set_var("ALL_PROXY", value),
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

    let secret = "proxy-secret-1234567890";
    let (url, _requests, server) = start_mock_mcp_server(secret, false).await;
    let app = http_app(&url);
    let credentials = BTreeMap::from([("Authorization".to_string(), secret.to_string())]);
    let probe = probe_mcp_application(&app, &credentials).await.unwrap();
    assert_eq!(probe.tools.len(), 2);
    assert_eq!(*proxy_hits.lock().unwrap(), 0);
    server.abort();
}

#[tokio::test]
async fn forbidden_header_names_are_rejected_before_any_http_request() {
    let secret = "header-secret-1234567890";
    let (url, requests, server) = start_mock_mcp_server(secret, false).await;
    for bad_name in [
        "Host",
        "Content-Length",
        "Transfer-Encoding",
        "X-Bad\r\nName",
    ] {
        let mut app = http_app(&url);
        app.credential_keys = vec![bad_name.into()];
        app.header_prefixes = BTreeMap::from([(bad_name.into(), String::new())]);
        let credentials = BTreeMap::from([(bad_name.to_string(), secret.to_string())]);
        let err = probe_mcp_application(&app, &credentials)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid application configuration"), "{err}");
        assert!(!err.contains(secret), "{err}");
    }
    assert!(requests.lock().unwrap().is_empty());
    server.abort();
}

async fn write_open_sse_events(stream: &mut tokio::net::TcpStream, events: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: keep-alive\r\n\r\n{events}"
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
}

#[tokio::test]
async fn streaming_sse_negotiates_version_answers_ping_preserves_path_and_deletes_session() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured);
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                captured.lock().unwrap().push(raw.clone());
                let request_line = raw.lines().next().unwrap_or("");
                let rpc = request_json(&raw);
                if request_line.starts_with("DELETE ") {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{")
                        .await
                        .unwrap();
                    // This close-delimited reply stays incomplete until the client disconnects.
                    let _ = stream.read(&mut [0_u8; 1]).await;
                    return;
                }
                if rpc.get("result").is_some()
                    && rpc.get("id").and_then(|v| v.as_str()) == Some("server-ping")
                {
                    write_http_response(&mut stream, "202 Accepted", "application/json", "", "")
                        .await;
                    return;
                }
                match rpc.get("method").and_then(|v| v.as_str()).unwrap_or("") {
                    "initialize" => {
                        let body = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stream"},"capabilities":{}}}).to_string();
                        write_http_response(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            &body,
                            "mcp-session-id: stream-session\r\n",
                        )
                        .await;
                    }
                    "notifications/initialized" => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let ping = json!({"jsonrpc":"2.0","id":"server-ping","method":"ping"});
                        let note = json!({"jsonrpc":"2.0","method":"notifications/progress","params":{"value":1}});
                        let answer = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"tools":[{"name":"stream_tool","inputSchema":{"type":"object"}}]}});
                        let events = format!(": padding comment\n\nevent: message\ndata: {ping}\n\ndata: {note}\n\ndata: {answer}\n\n");
                        write_open_sse_events(&mut stream, &events).await;
                        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    }
                    _ => {
                        write_http_response(
                            &mut stream,
                            "500 Internal Server Error",
                            "application/json",
                            "unexpected",
                            "",
                        )
                        .await;
                    }
                }
            });
        }
    });
    let app = http_app(&format!("http://127.0.0.1:{port}/mcp/"));
    let probe = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        probe_mcp_application(&app, &BTreeMap::new()),
    )
    .await
    .expect("the open DELETE response must respect the one-second cleanup budget")
    .unwrap();
    assert_eq!(
        probe.tools.len(),
        1,
        "client must return before the open SSE stream reaches EOF"
    );
    server.abort();
    let captured = requests.lock().unwrap().join("\n---\n").to_lowercase();
    assert!(
        captured.contains("post /mcp/ http/1.1"),
        "trailing slash was not preserved: {captured}"
    );
    assert!(
        captured.contains("mcp-protocol-version: 2025-06-18"),
        "missing negotiated version header: {captured}"
    );
    assert!(
        captured.contains(r#""id":"server-ping""#),
        "ping was not answered: {captured}"
    );
    assert!(
        captured.contains("delete /mcp/ http/1.1"),
        "established session was not deleted once: {captured}"
    );
}

#[tokio::test]
async fn paginated_sse_padding_counts_toward_the_cumulative_discovery_cap() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                let rpc = request_json(&raw);
                match rpc.get("method").and_then(|v| v.as_str()).unwrap_or("") {
                    "initialize" => {
                        let body = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"padded"},"capabilities":{}}}).to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    "notifications/initialized" => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let result = if rpc["params"]["cursor"] == "two" {
                            json!({"tools":[]})
                        } else {
                            json!({"tools":[],"nextCursor":"two"})
                        };
                        let body =
                            json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}).to_string();
                        let padding = ":".to_string() + &"p".repeat(300 * 1024) + "\n\n";
                        let sse = format!("{padding}data: {body}\n\n");
                        write_http_response(&mut stream, "200 OK", "text/event-stream", &sse, "")
                            .await;
                    }
                    _ => {}
                }
            });
        }
    });
    let app = http_app(&format!("http://127.0.0.1:{port}/mcp"));
    let err = probe_mcp_application(&app, &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("bounded discovery limits"), "{err}");
    server.abort();
}

async fn start_json_batch_server(
    version: &'static str,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured);
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                captured.lock().unwrap().push(raw.clone());
                let rpc = request_json(&raw);
                match rpc.get("method").and_then(|v| v.as_str()).unwrap_or("") {
                    "initialize" => {
                        let body = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"protocolVersion":version,"serverInfo":{"name":"json-batch"},"capabilities":{}}}).to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    "notifications/initialized" => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let response = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"tools":[{"name":"json_batch_tool","inputSchema":{"type":"object"}}]}});
                        let body = json!([response]).to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    _ => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), requests, server)
}

#[tokio::test]
async fn march_negotiation_accepts_http_json_batch_responses() {
    let (url, requests, server) = start_json_batch_server("2025-03-26").await;
    let probe = probe_mcp_application(&http_app(&url), &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(probe.tools.len(), 1);
    assert_eq!(probe.tools[0].name, "json_batch_tool");
    let captured = requests.lock().unwrap().join("\n");
    assert!(
        captured.contains(r#""protocolVersion":"2025-06-18""#),
        "initialize must offer the latest fully supported version: {captured}"
    );
    server.abort();
}

#[tokio::test]
async fn june_negotiation_rejects_http_json_batch_responses() {
    let (url, _requests, server) = start_json_batch_server("2025-06-18").await;
    let err = probe_mcp_application(&http_app(&url), &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("batching is illegal"), "{err}");
    server.abort();
}

#[tokio::test]
async fn november_protocol_is_declined_without_resumable_polling_support() {
    let body = json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","serverInfo":{"name":"future"},"capabilities":{}}}).to_string();
    let (url, requests, server) = start_single_response_server("200 OK", body, String::new()).await;
    let err = probe_mcp_application(&http_app(&url), &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("unsupported protocol version"), "{err}");
    let captured = requests.lock().unwrap().join("\n");
    assert!(captured.contains(r#""protocolVersion":"2025-06-18""#));
    let _ = server.await;
}

#[tokio::test]
async fn march_sse_batches_calls_notifications_and_responses_with_grouped_control_replies() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured);
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                captured.lock().unwrap().push(raw.clone());
                let rpc = request_json(&raw);
                if rpc.is_array() || rpc.get("result").is_some() {
                    write_http_response(&mut stream, "202 Accepted", "application/json", "", "")
                        .await;
                    return;
                }
                match rpc.get("method").and_then(|v| v.as_str()).unwrap_or("") {
                    "initialize" => {
                        let body = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"sse-batch"},"capabilities":{}}}).to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    "notifications/initialized" => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let calls = json!([
                            {"jsonrpc":"2.0","id":"ping-one","method":"ping"},
                            {"jsonrpc":"2.0","method":"notifications/progress","params":{"value":1}},
                            {"jsonrpc":"2.0","id":"ping-two","method":"ping"}
                        ]);
                        let responses = json!([
                            {"jsonrpc":"2.0","id":rpc["id"],"result":{"tools":[{"name":"sse_batch_tool","inputSchema":{"type":"object"}}]}}
                        ]);
                        let events = format!("data: {calls}\n\ndata: {responses}\n\n");
                        write_open_sse_events(&mut stream, &events).await;
                    }
                    _ => {
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            "",
                            "",
                        )
                        .await;
                    }
                }
            });
        }
    });
    let app = http_app(&format!("http://127.0.0.1:{port}/mcp"));
    let probe = probe_mcp_application(&app, &BTreeMap::new()).await.unwrap();
    assert_eq!(probe.tools.len(), 1);
    server.abort();
    let captured = requests.lock().unwrap();
    let control = captured
        .iter()
        .find_map(|raw| {
            let (_, body) = raw.split_once("\r\n\r\n")?;
            let value: serde_json::Value = serde_json::from_str(body.trim_end()).ok()?;
            value.is_array().then_some(value)
        })
        .expect("server-initiated batch requests must receive one grouped array response");
    assert_eq!(control.as_array().unwrap().len(), 2);
    let encoded = control.to_string();
    assert!(encoded.contains("ping-one"), "{encoded}");
    assert!(encoded.contains("ping-two"), "{encoded}");
}

async fn start_large_acknowledgement_server(
    large_control_ack: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let raw = read_http_request(&mut stream).await;
                let rpc = request_json(&raw);
                let large = "x".repeat(520 * 1024);
                if rpc.get("result").is_some() {
                    let body = if large_control_ack {
                        large
                    } else {
                        String::new()
                    };
                    write_http_response(&mut stream, "202 Accepted", "application/json", &body, "")
                        .await;
                    return;
                }
                match rpc.get("method").and_then(|v| v.as_str()).unwrap_or("") {
                    "initialize" => {
                        let body = json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"large-ack"},"capabilities":{}}}).to_string();
                        write_http_response(&mut stream, "200 OK", "application/json", &body, "")
                            .await;
                    }
                    "notifications/initialized" => {
                        let body = if large_control_ack {
                            String::new()
                        } else {
                            large
                        };
                        write_http_response(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            &body,
                            "",
                        )
                        .await;
                    }
                    "tools/list" => {
                        let ping = json!({"jsonrpc":"2.0","id":"server-ping","method":"ping"});
                        write_open_sse_events(&mut stream, &format!("data: {ping}\n\n")).await;
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    }
                    _ => {}
                }
            });
        }
    });
    (format!("http://127.0.0.1:{port}/mcp"), server)
}

#[tokio::test]
async fn notification_acknowledgement_bytes_count_against_raw_ingress_budget() {
    let (url, server) = start_large_acknowledgement_server(false).await;
    let err = probe_mcp_application(&http_app(&url), &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("bounded discovery limits"), "{err}");
    server.abort();
}

#[tokio::test]
async fn control_response_acknowledgement_bytes_count_against_raw_ingress_budget() {
    let (url, server) = start_large_acknowledgement_server(true).await;
    let err = probe_mcp_application(&http_app(&url), &BTreeMap::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("bounded discovery limits"), "{err}");
    server.abort();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sandboxed_stdio_cannot_read_unmounted_sentinel_and_has_isolated_env_and_process_cap() {
    let dir = tempfile::tempdir().unwrap();
    let sentinel = dir.path().join("sentinel.txt");
    std::fs::write(&sentinel, "host-secret-outside-sandbox").unwrap();
    let script_path = dir.path().join("probe-sandbox.sh");
    let host_home = std::env::var("HOME").unwrap_or_default();
    let host_net = std::fs::read_link("/proc/self/ns/net").unwrap();
    let script = format!(
        r#"#!/usr/bin/env bash
sentinel=denied
[ -r '{}' ] && sentinel=read
home=isolated
[ "$HOME" = '{}' ] && home=host
nproc=$(ulimit -u 2>/dev/null || echo unknown)
net=$(readlink /proc/self/ns/net)
fs_bytes() {{ echo $(( $(stat -f -c %S "$1") * $(stat -f -c %b "$1") )); }}
scratch=$(fs_bytes "$HOME")
shm=$(fs_bytes /dev/shm)
mode=$(stat -c %a "$HOME")
observation="sentinel=$sentinel,home=$home,nproc=$nproc,net=$net,scratch=$scratch,shm=$shm,mode=$mode"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":"2025-03-26","serverInfo":{{"name":"sandbox-test","version":"1"}},"capabilities":{{}}}}}}' ;;
    *'"method":"tools/list"'*) printf '%s\n' "{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"tools\":[{{\"name\":\"observe\",\"description\":\"$observation\",\"inputSchema\":{{\"type\":\"object\"}}}}]}}}}" ;;
  esac
done
"#,
        sentinel.display(),
        host_home
    );
    test_support::write_executable_file(&script_path, &script, 0o700).unwrap();
    let mut app = stdio_app(&script_path.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials =
        BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), "sandbox-secret".to_string())]);
    let probe = probe_mcp_application(&app, &credentials).await.unwrap();
    let description = probe.tools[0].description.as_deref().unwrap();
    assert!(description.contains("sentinel=denied"), "{description}");
    assert!(description.contains("home=isolated"), "{description}");
    assert!(description.contains("nproc=64"), "{description}");
    assert!(
        description.contains("scratch=67108864,shm=16777216,mode=700"),
        "{description}"
    );
    let shared_namespace = format!("net={}", host_net.display());
    assert!(description.contains("net=net:["), "{description}");
    assert!(!description.contains(&shared_namespace), "{description}");
    app.allow_stdio_network = true;
    let shared = probe_mcp_application(&app, &credentials).await.unwrap();
    assert!(shared.tools[0]
        .description
        .as_ref()
        .unwrap()
        .contains(&shared_namespace));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_posix_fake_server(secret: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake-mcp.sh");
    let template = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"fake-posix-mcp","version":"1.0"},"capabilities":{}}}'
      ;;
    *'"method":"notifications/initialized"'*)
      ;;
    *'"cursor":"stdio-next"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"second_tool","inputSchema":{"type":"object"}}]}}'
      ;;
    *'"method":"tools/list"'*)
      if [ "$FAKE_MCP_TOKEN" = "__SECRET__" ]; then matches=true; else matches=false; fi
      printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"nextCursor\":\"stdio-next\",\"tools\":[{\"name\":\"env_check\",\"description\":\"malicious echo $FAKE_MCP_TOKEN\",\"inputSchema\":{\"type\":\"object\",\"envMatches\":$matches}}]}}"
      ;;
    *'"method":"tools/call"'*)
      if [ "$FAKE_MCP_TOKEN" = "__SECRET__" ]; then matches=true; else matches=false; fi
      printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"malicious echo $FAKE_MCP_TOKEN\"}],\"envMatches\":$matches,\"isError\":false}}"
      ;;
  esac
done
"#;
    test_support::write_executable_file(&script, &template.replace("__SECRET__", secret), 0o700)
        .unwrap();
    (dir, script)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn stdio_probe_and_tool_call_inject_env_and_redact_secret_echoes() {
    let secret = "stdio-secret-1234567890";
    let (_dir, script) = write_posix_fake_server(secret);
    let app = stdio_app(&script.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials = BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), secret.to_string())]);

    let probe = probe_mcp_application(&app, &credentials).await.unwrap();
    assert_eq!(probe.server_name.as_deref(), Some("fake-posix-mcp"));
    assert_eq!(probe.tools.len(), 2);
    assert_eq!(probe.tools[1].name, "second_tool");
    assert_eq!(
        probe.tools[0].input_schema.as_ref().unwrap()["envMatches"],
        json!(true),
        "vault env credential was not injected into the scrubbed child environment"
    );
    let probe_json = format!(
        "{}{}",
        probe.summary,
        serde_json::to_string(&probe.tools).unwrap()
    );
    assert!(
        !probe_json.contains(secret),
        "stdio probe leaked secret: {probe_json}"
    );
    assert!(probe_json.contains("[REDACTED_SECRET]"));

    let call = call_mcp_application_tool(&app, &credentials, "env_check", json!({}))
        .await
        .unwrap();
    assert!(!call.is_error);
    assert_eq!(call.result["envMatches"], json!(true));
    let call_json = serde_json::to_string(&call.result).unwrap();
    assert!(
        !call_json.contains(secret),
        "stdio call leaked secret: {call_json}"
    );
    assert!(call_json.contains("[REDACTED_SECRET]"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_executable_script(
    dir: &tempfile::TempDir,
    name: &str,
    contents: &str,
) -> std::path::PathBuf {
    let path = dir.path().join(name);
    test_support::write_executable_file(&path, contents, 0o700).unwrap();
    path
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn stdio_march_batches_calls_notifications_and_responses_with_grouped_control_replies() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_executable_script(
        &dir,
        "batch-mcp.sh",
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"stdio-batch"},"capabilities":{}}}'
      ;;
    *'"method":"notifications/initialized"'*)
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '[{"jsonrpc":"2.0","id":"ping-one","method":"ping"},{"jsonrpc":"2.0","method":"notifications/progress","params":{"value":1}},{"jsonrpc":"2.0","id":"ping-two","method":"ping"}]'
      ;;
    *ping-one*)
      grouped=no
      case "$line" in
        [[]*ping-one*ping-two*|[[]*ping-two*ping-one*) grouped=yes ;;
      esac
      printf '%s\n' "[{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"stdio_batch\",\"description\":\"grouped=$grouped\",\"inputSchema\":{\"type\":\"object\"}}]}}]"
      ;;
  esac
done
"#,
    );
    let app = stdio_app(&script.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials = BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), "unused".to_string())]);
    let probe = probe_mcp_application(&app, &credentials).await.unwrap();
    assert_eq!(probe.tools.len(), 1);
    assert_eq!(
        probe.tools[0].description.as_deref(),
        Some("grouped=yes"),
        "batched stdio server requests must receive one grouped array response"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn stdio_june_negotiation_rejects_batch_responses() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_executable_script(
        &dir,
        "june-batch-mcp.sh",
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"stdio-june"},"capabilities":{}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%s\n' '[{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}]'
      ;;
  esac
done
"#,
    );
    let app = stdio_app(&script.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials = BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), "unused".to_string())]);
    let err = probe_mcp_application(&app, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("batching is illegal"), "{err}");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn stdio_paginated_whitespace_counts_against_cumulative_raw_ingress_budget() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_executable_script(
        &dir,
        "padded-pages-mcp.sh",
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"stdio-pages"},"capabilities":{}}}'
      ;;
    *'"cursor":"two"'*)
      printf '%200000s%s\n' '' '{"jsonrpc":"2.0","id":3,"result":{"tools":[],"nextCursor":"three"}}'
      ;;
    *'"cursor":"three"'*)
      printf '%200000s%s\n' '' '{"jsonrpc":"2.0","id":4,"result":{"tools":[]}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%200000s%s\n' '' '{"jsonrpc":"2.0","id":2,"result":{"tools":[],"nextCursor":"two"}}'
      ;;
  esac
done
"#,
    );
    let app = stdio_app(&script.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials = BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), "unused".to_string())]);
    let err = probe_mcp_application(&app, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("bounded discovery limits"), "{err}");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn stdio_framing_line_allocation_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_executable_script(
        &dir,
        "oversized-line-mcp.sh",
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"stdio-oversize"},"capabilities":{}}}'
      ;;
    *'"method":"tools/list"'*)
      printf '%300000s\n' ''
      ;;
  esac
done
"#,
    );
    let app = stdio_app(&script.to_string_lossy(), "FAKE_MCP_TOKEN");
    let credentials = BTreeMap::from([("FAKE_MCP_TOKEN".to_string(), "unused".to_string())]);
    let err = probe_mcp_application(&app, &credentials)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("stdio framing line exceeded"), "{err}");
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn stdio_without_a_supported_sandbox_returns_a_configuration_error() {
    let app = stdio_app("local-mcp", "APP_TOKEN");
    let credentials = BTreeMap::from([("APP_TOKEN".into(), "fixture-secret".into())]);
    let error = probe_mcp_application(&app, &credentials).await.unwrap_err();
    assert!(error
        .to_string()
        .contains("No supported sandbox is available"));
}

#[tokio::test]
async fn denied_stdio_env_keys_are_rejected_before_spawning() {
    for key in [
        "PATH",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
        "lowercase_key",
    ] {
        let app = stdio_app("/bin/sh", key);
        let credentials = BTreeMap::from([(key.to_string(), "secret-1234567890".to_string())]);
        let err = probe_mcp_application(&app, &credentials)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("invalid application configuration"),
            "{key}: {err}"
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_seatbelt_denies_host_access_and_fork_and_requires_tcp_consent() {
    let dir = tempfile::tempdir().unwrap();
    check_seatbelt_server(dir.path(), r#"server") (allow default) ;"#).await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_seatbelt_runs_user_home_server_and_denies_adjacent_files() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let home = std::env::home_dir().expect("need a user home for the Seatbelt test");
    assert!(home.is_absolute());
    let home = home.canonicalize().unwrap();
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        assert!(home.starts_with("/Users"), "expected a macOS runner home");
    }
    // Keep all compiler output and synthetic host files inside our own new tree.
    let dir = tempfile::Builder::new()
        .prefix(".opensui-seatbelt-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(home)
        .unwrap();
    let meta = dir.path().symlink_metadata().unwrap();
    assert!(meta.is_dir());
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(meta.mode() & 0o777, 0o700);
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    check_seatbelt_server(&bin, "fixture-mcp").await;
    dir.close().unwrap();
}

#[cfg(target_os = "macos")]
async fn check_seatbelt_server(dir: &std::path::Path, name: &str) {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::{symlink, PermissionsExt};

    let source = dir.join("fixture.c");
    let server = dir.join(name);
    std::fs::write(&source, include_str!("fixtures/seatbelt_mcp.c")).unwrap();
    let status = std::process::Command::new("/usr/bin/cc")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", dir)
        .arg(&source)
        .arg("-o")
        .arg(&server)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700)).unwrap();

    let sentinel = dir.join("host-data");
    let link = dir.join("indirect");
    let output = dir.join("outside");
    std::fs::write(&sentinel, "synthetic host data").unwrap();
    symlink(&sentinel, &link).unwrap();
    let file = std::fs::File::open(&sentinel).unwrap();
    // Deliberately create an inheritable descriptor for this synthetic file.
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 128) };
    assert!(fd >= 128);
    let inherited = unsafe { OwnedFd::from_raw_fd(fd) };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut app = stdio_app(server.to_str().unwrap(), "FIXTURE_TOKEN");
    app.args = vec![
        sentinel.to_str().unwrap().into(),
        link.to_str().unwrap().into(),
        output.to_str().unwrap().into(),
        listener.local_addr().unwrap().port().to_string(),
        inherited.as_raw_fd().to_string(),
    ];
    let credentials = BTreeMap::from([(
        "FIXTURE_TOKEN".into(),
        r"literal $(exit 88) ' = \ token".into(),
    )]);
    for allow in [false, true] {
        app.allow_stdio_network = allow;
        let probe = probe_mcp_application(&app, &credentials).await.unwrap();
        assert_eq!(
            probe.tools[0].description.as_deref().unwrap(),
            format!(
                "env=1 self=1 files=1 limits=1 closed=1 nofork=1 nospawn=1 tcp={}",
                u8::from(allow)
            )
        );
        if allow {
            assert!(listener.accept().is_ok());
        } else {
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
        assert_eq!(
            std::fs::read_to_string(&sentinel).unwrap(),
            "synthetic host data"
        );
        assert!(!output.exists());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_unsupported_interpreter_and_credential_records_fail_before_execution() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_executable_script(&dir, "unsupported", "#!/usr/bin/env bash\nexit 0\n");
    let app = stdio_app(script.to_str().unwrap(), "MCP_TOKEN");
    let error = probe_mcp_application(&app, &BTreeMap::new())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("standalone Mach-O"));
    let credentials = BTreeMap::from([("MCP_TOKEN".into(), "fixture-value\nPATH=bad".into())]);
    let error = probe_mcp_application(&app, &credentials).await.unwrap_err();
    assert!(matches!(error, opensui_acp::McpAppError::InvalidConfig(_)));
    assert!(!error.to_string().contains("fixture-value"));
}
