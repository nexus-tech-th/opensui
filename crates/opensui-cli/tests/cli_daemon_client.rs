use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::{Listener, ListenerExt};
use axum::{Json, Router};
use opensui_cli::bootstrap::initialize_data_dir;
use opensui_cli::client::DaemonClient;
use serde_json::json;
use tokio::process::Command;
use tokio::task::JoinHandle;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: String,
}

#[derive(Clone)]
struct MockState {
    token: &'static str,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    sign_in_status: Arc<AtomicU16>,
}

struct MockDaemon {
    url: String,
    state: MockState,
    connections: Arc<Mutex<Vec<Instant>>>,
    join: JoinHandle<()>,
}

impl MockDaemon {
    async fn spawn() -> Self {
        Self::spawn_after_connection_failures(0).await
    }

    async fn spawn_after_connection_failures(failures: usize) -> Self {
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("bind mock daemon");
        let addr = listener.local_addr().expect("mock daemon addr");
        let state = MockState {
            token: TOKEN,
            requests: Arc::new(Mutex::new(Vec::new())),
            sign_in_status: Arc::new(AtomicU16::new(StatusCode::OK.as_u16())),
        };
        let app = Router::new()
            .fallback(any(mock_handler))
            .with_state(state.clone());
        let connections = Arc::new(Mutex::new(Vec::new()));
        let recorded = connections.clone();
        let mut listener = listener.tap_io(move |_| {
            recorded.lock().unwrap().push(Instant::now());
        });
        let join = tokio::spawn(async move {
            // Close before sending any HTTP response, keeping the same port bound.
            for _ in 0..failures {
                drop(listener.accept().await);
            }
            axum::serve(listener, app).await.expect("serve mock daemon");
        });
        Self {
            url: format!("http://{addr}"),
            state,
            connections,
            join,
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.join.abort();
    }
}

async fn mock_handler(State(state): State<MockState>, req: Request<Body>) -> Response {
    let method = req.method().as_str().to_string();
    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| req.uri().path().to_string());
    let authorization = req
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = to_bytes(req.into_body(), 16 * 1024)
        .await
        .unwrap_or_default();
    let body = String::from_utf8_lossy(&bytes).to_string();
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(RecordedRequest {
            method: method.clone(),
            path: path.clone(),
            authorization,
            body,
        });

    let path_only = path.split('?').next().unwrap_or(path.as_str());
    match (method.as_str(), path_only) {
        ("GET", "/api/applications") => json_response(
            StatusCode::OK,
            json!({"applications":[{"id":"app_notes"}],"catalog":[{"slug":"notion"}]}),
        ),
        ("POST", "/api/applications")
            if serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["slug"]
                == "retry-receipt"
                && state.requests.lock().unwrap().len() == 1 =>
        {
            (StatusCode::CREATED, "incomplete receipt").into_response()
        }
        ("POST", "/api/applications") => json_response(
            StatusCode::CREATED,
            json!({"application":{"id":"app_notes"}}),
        ),
        ("GET", "/api/applications/app_notes/agent-tools") => {
            json_response(StatusCode::OK, json!({"tools":["read_note"]}))
        }
        ("PUT", "/api/applications/app_notes/agent-tools") => {
            json_response(StatusCode::OK, serde_json::from_slice(&bytes).unwrap())
        }
        ("GET", "/api/applications/app_notes" | "/api/applications/redirect") => json_response(
            StatusCode::OK,
            json!({"application":{"updated_at":"2026-01-30T12:00:00Z"}}),
        ),
        ("PATCH", "/api/applications/app_notes") => json_response(
            StatusCode::BAD_REQUEST,
            json!({"error":"rejected fixture-value-7218"}),
        ),
        ("PATCH", "/api/applications/redirect") => (
            StatusCode::TEMPORARY_REDIRECT,
            [(axum::http::header::LOCATION, "/unexpected")],
        )
            .into_response(),
        ("GET", "/health") => json_response(
            StatusCode::OK,
            json!({"status":"ok","service":"opensui-server","version":"0.1.0","auth_required":true}),
        ),
        ("GET", "/api/agents") => json_response(
            StatusCode::OK,
            json!([{"id":"agent-1","name":"Mizu","status":"IDLE","primary_provider":"claude-code","primary_model":"claude-opus-5-5"}]),
        ),
        ("GET", "/api/missions") => json_response(
            StatusCode::OK,
            json!([{"id":"mis-1","title":"Ship OpenSUI","mode":"greenfield_build","status":"active","progress_pct":42,"active_items":2,"completed_items":3,"blocked_items":0,"updated_at":"2026-01-01T00:00:00Z"}]),
        ),
        ("GET", "/api/attention") => json_response(StatusCode::OK, json!([])),
        ("GET", "/api/sandbox/capabilities") => json_response(
            StatusCode::OK,
            json!({"active_tier":"tier1","bwrap_available":true,"container_runtime":null,"tiers":[]}),
        ),
        ("GET", "/api/quota/limits") => json_response(
            StatusCode::OK,
            json!({"providers":[{"provider_id":"claude-code","status":"healthy","used_pct":41.0,"remaining_pct":59.0,"human_reserve_pct":20.0,"burn_rate_pct_per_hour":1.2,"active_model":"claude-opus-5-5","reset_at":"2026-01-01T05:00:00Z"}],"global_human_reserve_pct":20.0}),
        ),
        ("POST", "/api/quota/probe") => json_response(
            StatusCode::OK,
            json!({"outcomes":[{"account":{"id":"acct-1","provider":"claude-code"},"error":null}]}),
        ),
        ("POST", "/api/auth/sign-in-links") => {
            let status = StatusCode::from_u16(state.sign_in_status.load(Ordering::SeqCst))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            json_response(status, mock_sign_in_links())
        }
        ("POST", "/api/connect/pair") => json_response(
            StatusCode::CREATED,
            json!({
                "session_id":"pair-session-1",
                "qr_uri":"opensui://pair?session=pair-session-1&psk=pairingsecret123",
                "short_code":"ABCD-1234-EFGH",
                "sas_fingerprint":"pre-handshake",
                "sas_verified":false,
                "expires_at":"2026-01-01T00:10:00Z"
            }),
        ),
        ("GET", "/api/leak") => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "failure token={} psk=pairingsecret123 {{\"secret\":\"topsecret\"}}",
                state.token
            ),
        )
            .into_response(),
        _ => json_response(StatusCode::NOT_FOUND, json!({"error":"not_found"})),
    }
}

fn mock_sign_in_links() -> serde_json::Value {
    json!({
        "expires_at":"2026-12-07T10:15:00Z",
        "ttl_seconds":900,
        "links":[{"kind":"local","url":"http://127.0.0.1:4310/#signin=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
        "remote_access":{"local_url":"http://127.0.0.1:4310","tailscale":{"state":"off","url":null,"ipv4":null,"ipv6":null,"dns_name":null,"detail":null}}
    })
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    (status, Json(value)).into_response()
}

fn write_daemon_token(data_dir: &Path) {
    std::fs::create_dir_all(data_dir).expect("create data dir");
    std::fs::write(data_dir.join("daemon.token"), format!("{TOKEN}\n")).expect("write token");
}

async fn run_cli(data_dir: &Path, daemon_url: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_opensui"))
        .env("OPENSUI_DATA_DIR", data_dir)
        .env("OPENSUI_DAEMON_URL", daemon_url)
        .args(args)
        .output()
        .await
        .expect("run opensui cli")
}

fn assert_success(output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        output.status.success(),
        "CLI failed\nstatus: {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        stdout,
        stderr
    );
    stdout
}

#[tokio::test]
async fn daemon_client_injects_bearer_auth_on_every_api_request() {
    let server = MockDaemon::spawn().await;
    let client = DaemonClient::new(&server.url, TOKEN).expect("client");

    client
        .get("/api/missions")
        .await
        .expect("missions response");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/missions");
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );
}

#[tokio::test]
async fn apps_cli_uses_catalog_slug_and_keeps_write_only_responses_private() {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let server = MockDaemon::spawn().await;
    let temp = tempfile::tempdir().unwrap();
    write_daemon_token(temp.path());
    let catalog = run_cli(temp.path(), &server.url, &["apps", "catalog"]).await;
    let value: serde_json::Value = serde_json::from_str(&assert_success(&catalog)).unwrap();
    assert_eq!(value, json!([{"slug":"notion"}]));

    let install = run_cli(temp.path(), &server.url, &["apps", "install", "notion"]).await;
    assert_success(&install);
    let recorded = server.requests();
    assert_eq!(recorded[1].path, "/api/applications");
    let body: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
    assert_eq!(body["slug"], "notion");
    assert!(uuid::Uuid::parse_str(body["client_request_id"].as_str().unwrap()).is_ok());

    for (id, expected_status) in [("app_notes", "400"), ("redirect", "307")] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_opensui"))
            .env("OPENSUI_DATA_DIR", temp.path())
            .env("OPENSUI_DAEMON_URL", &server.url)
            .args(["apps", "update", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"credentials":{"Authorization":"fixture-value-7218"}}"#)
            .await
            .unwrap();
        let output = child.wait_with_output().await.unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(expected_status));
        assert!(!stderr.contains("fixture-value-7218"));
    }
    for patch in server
        .requests()
        .iter()
        .filter(|request| request.method == "PATCH")
    {
        let body: serde_json::Value = serde_json::from_str(&patch.body).unwrap();
        assert_eq!(body["base_revision"], "2026-01-30T12:00:00Z");
    }
    assert!(server.requests().iter().all(|r| r.path != "/unexpected"));
}

#[tokio::test]
async fn apps_cli_retries_a_lost_receipt_with_the_same_install_id() {
    let server = MockDaemon::spawn().await;
    let temp = tempfile::tempdir().unwrap();
    write_daemon_token(temp.path());
    assert_success(
        &run_cli(
            temp.path(),
            &server.url,
            &["apps", "install", "retry-receipt"],
        )
        .await,
    );
    let first = server.requests();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].body, first[1].body);
    let body: serde_json::Value = serde_json::from_str(&first[0].body).unwrap();
    let id = body["client_request_id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_success(
        &run_cli(
            temp.path(),
            &server.url,
            &["apps", "install", "retry-receipt", "--request-id", id],
        )
        .await,
    );
    assert_eq!(server.requests()[2].body, first[0].body);
}

#[tokio::test]
async fn apps_cli_reads_replaces_and_revokes_droplet_tool_grants() {
    let server = MockDaemon::spawn().await;
    let temp = tempfile::tempdir().unwrap();
    write_daemon_token(temp.path());
    for (flags, method, expected) in [
        (vec![], "GET", json!({"tools":["read_note"]})),
        (
            vec!["--allow", "read_note", "--allow", "find_notes"],
            "PUT",
            json!({"tools":["read_note","find_notes"]}),
        ),
        (vec!["--clear"], "PUT", json!({"tools":[]})),
    ] {
        let mut args = vec!["apps", "permissions", "app_notes"];
        args.extend(flags);
        let output = run_cli(temp.path(), &server.url, &args).await;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&assert_success(&output)).unwrap(),
            expected
        );
        let request = server.requests().pop().unwrap();
        assert_eq!(request.method, method);
        assert_eq!(request.path, "/api/applications/app_notes/agent-tools");
    }

    let conflict = run_cli(
        temp.path(),
        &server.url,
        &[
            "apps",
            "permissions",
            "app_notes",
            "--allow",
            "read_note",
            "--clear",
        ],
    )
    .await;
    assert!(!conflict.status.success());
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn daemon_client_redacts_token_psk_and_secret_shapes_from_errors() {
    let server = MockDaemon::spawn().await;
    let client = DaemonClient::new(&server.url, TOKEN).expect("client");

    let err = client
        .get("/api/leak")
        .await
        .expect_err("leak endpoint fails");
    let message = err.to_string();
    assert!(
        !message.contains(TOKEN),
        "error leaked daemon token: {message}"
    );
    assert!(
        !message.contains("pairingsecret123"),
        "error leaked pairing secret: {message}"
    );
    assert!(
        !message.contains("topsecret"),
        "error leaked JSON secret: {message}"
    );
    assert!(message.contains("[redacted]"));
}

#[tokio::test]
async fn pair_start_uses_live_daemon_and_prints_no_psk_or_qr_uri() {
    let server = MockDaemon::spawn().await;
    let temp = tempfile::tempdir().expect("tempdir");
    write_daemon_token(temp.path());

    let output = run_cli(
        temp.path(),
        &server.url,
        &["pair", "start", "--device-name", "Test Phone"],
    )
    .await;
    let stdout = assert_success(&output);
    assert!(stdout.contains("pair-session-1"));
    assert!(stdout.contains("ABCD-1234-EFGH"));
    assert!(stdout.contains("SAS reminder:"));
    assert!(!stdout.contains("psk="), "stdout leaked psk: {stdout}");
    assert!(
        !stdout.contains("pairingsecret123"),
        "stdout leaked pairing secret: {stdout}"
    );
    assert!(
        !stdout.contains("opensui://pair"),
        "stdout printed QR URI: {stdout}"
    );
    assert_eq!(stdout.lines().count(), 4, "pair output must stay minimal");

    let requests = server.requests();
    let pair_request = requests
        .iter()
        .find(|request| request.path == "/api/connect/pair")
        .expect("pair endpoint called");
    assert_eq!(pair_request.method, "POST");
    assert_eq!(
        pair_request.authorization.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert!(pair_request.body.contains("Test Phone"));
}

#[tokio::test]
async fn status_mission_and_quota_commands_use_live_daemon_api() {
    let server = MockDaemon::spawn().await;
    let temp = tempfile::tempdir().expect("tempdir");
    write_daemon_token(temp.path());

    let status = run_cli(temp.path(), &server.url, &["status"]).await;
    let status_out = assert_success(&status);
    assert!(status_out.contains("Live Daemon Dashboard"));
    assert!(status_out.contains("RUNNING"));
    assert!(status_out.contains("claude-code"));

    let mission = run_cli(temp.path(), &server.url, &["mission", "list"]).await;
    let mission_out = assert_success(&mission);
    assert!(mission_out.contains("mis-1"));
    assert!(mission_out.contains("Ship OpenSUI"));

    let quota = run_cli(temp.path(), &server.url, &["quota", "status"]).await;
    let quota_out = assert_success(&quota);
    assert!(quota_out.contains("global interactive human reserve"));
    assert!(quota_out.contains("claude-code"));

    let probe = run_cli(temp.path(), &server.url, &["quota", "probe"]).await;
    let probe_out = assert_success(&probe);
    assert!(probe_out.contains("Quota probe results"));

    let requests = server.requests();
    for path in [
        "/health",
        "/api/agents",
        "/api/missions",
        "/api/attention",
        "/api/sandbox/capabilities",
        "/api/quota/limits",
        "/api/quota/probe",
    ] {
        assert!(
            requests.iter().any(|request| request.path == path),
            "missing daemon request {path}; got {:?}",
            requests.iter().map(|r| r.path.as_str()).collect::<Vec<_>>()
        );
    }
    assert!(
        requests
            .iter()
            .all(|request| request.authorization.as_deref()
                == Some(format!("Bearer {TOKEN}").as_str())),
        "every operational request must carry bearer auth"
    );
}

#[tokio::test]
async fn init_creates_owner_only_data_dir_database_and_token_with_migrations() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("opensui-data");
    let report = initialize_data_dir(&data_dir, false)
        .await
        .expect("initialize data dir");

    assert!(report.migration_count >= 11);
    assert!(report.db_path.is_file());
    assert!(report.token_path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&data_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&report.db_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&report.token_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

fn write_test_token(data_dir: &Path) {
    write_daemon_token(data_dir);
}

#[tokio::test]
async fn link_wait_retries_connection_failures_at_about_half_second_cadence() {
    let server = MockDaemon::spawn_after_connection_failures(2).await;
    let temp = tempfile::tempdir().unwrap();
    write_test_token(temp.path());
    let output = run_cli(temp.path(), &server.url, &["link", "--wait", "3", "--json"]).await;
    assert!(
        output.status.success(),
        "link exited with {}",
        output.status
    );

    // Measure from actual attempts so process startup and teardown don't count.
    let attempts = server.connections.lock().unwrap();
    assert_eq!(attempts.len(), 3, "expected two failures and one success");
    let gaps = [attempts[1] - attempts[0], attempts[2] - attempts[1]];
    drop(attempts);
    // Both retries use the same 500 ms delay. Scheduling can stretch one
    // interval, so require neither retry to be early and at least one on time.
    assert!(
        gaps.iter().all(|gap| *gap >= Duration::from_millis(450))
            && gaps.iter().any(|gap| *gap < Duration::from_millis(750)),
        "expected roughly 500 ms between retries, got {gaps:?}"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/api/auth/sign-in-links");
    assert!(
        requests[0].authorization.as_deref() == Some(format!("Bearer {TOKEN}").as_str()),
        "sign-in request must carry the daemon bearer token"
    );
    let links: serde_json::Value = serde_json::from_slice(&output.stdout).expect("link JSON");
    assert!(
        links == mock_sign_in_links(),
        "unexpected sign-in link JSON"
    );
}

#[tokio::test]
async fn link_wait_does_not_retry_http_failures() {
    let server = MockDaemon::spawn().await;
    server
        .state
        .sign_in_status
        .store(StatusCode::INTERNAL_SERVER_ERROR.as_u16(), Ordering::SeqCst);
    let temp = tempfile::tempdir().unwrap();
    write_test_token(temp.path());
    let output = run_cli(temp.path(), &server.url, &["link", "--wait", "3", "--json"]).await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("HTTP 500"));
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn link_wait_gives_up_at_the_deadline_with_operator_message() {
    // Keep the port reserved without listening so every connection is refused.
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved
        .bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let addr = reserved.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    write_test_token(temp.path());
    let started = Instant::now();
    let output = run_cli(
        temp.path(),
        &format!("http://{addr}"),
        &["link", "--wait", "1", "--json"],
    )
    .await;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("OpenSUI isn't running here"), "{stderr}");
    assert!(stderr.contains("opensui service start"), "{stderr}");
    assert!(
        started.elapsed() >= Duration::from_millis(950),
        "deadline was not honored: {:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "wait did not give up promptly: {:?}",
        started.elapsed()
    );
}
