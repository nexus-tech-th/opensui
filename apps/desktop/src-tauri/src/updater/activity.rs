//! Never pause agents for an update or send the daemon bearer to the feed.
//! Probe the local daemon again at each disruptive user action.
use super::Problem;
use crate::{daemon, loopback_http, DaemonLifecycleState, DesktopState};
use loopback_http::LOOPBACK_HTTP_TIMEOUT;
use tauri::{AppHandle, Manager};
use url::Url;

pub(super) fn require_idle(app: &AppHandle) -> Result<(), Problem> {
    let state = app.state::<DesktopState>();
    if !state.ssh_tunnels().list_tunnels().is_empty() {
        return Err(Problem::Ssh);
    }
    match state.status().daemon_lifecycle {
        // No supervised local daemon. Remote daemons are independent of the shell.
        DaemonLifecycleState::Stopped => Ok(()),
        DaemonLifecycleState::Healthy { .. }
        | DaemonLifecycleState::Adopted { healthy: true, .. } => {
            let connection = state.daemon_connection().map_err(|_| Problem::Daemon)?;
            let token = connection.token.as_deref().ok_or(Problem::Daemon)?;
            check_loopback(&connection.base_url, token)
        }
        _ => Err(Problem::Daemon),
    }
}

fn check_loopback(origin: &str, token: &str) -> Result<(), Problem> {
    let url = |path: &str| Url::parse(&format!("{origin}{path}")).map_err(|_| Problem::Daemon);
    daemon::verify_daemon_ownership_with_token(
        &url(daemon::DEFAULT_ADOPTION_PROOF_PATH)?,
        token,
        LOOPBACK_HTTP_TIMEOUT,
    )
    .map_err(|_| Problem::Daemon)?;
    for (path, field, idle) in [
        (
            "/api/missions",
            "status",
            &[
                "DRAFT",
                "NEEDS_INPUT",
                "PLAN_READY",
                "AWAITING_APPROVAL",
                "BLOCKED_NEEDS_HUMAN",
                "PAUSED",
                "COMPLETE",
                "FAILED",
                "CANCELLED",
            ][..],
        ),
        (
            "/api/agents?include_archived=true",
            "status",
            &["IDLE", "PAUSED", "NEEDS_REVIEW", "NEEDS_YOU"],
        ),
        (
            "/api/threads",
            "work_state",
            &["idle", "paused", "result_available", "failed", "cancelled"],
        ),
    ] {
        let response = loopback_http::request_with_response_limit(
            "GET",
            &url(path)?,
            Some(token),
            None,
            LOOPBACK_HTTP_TIMEOUT,
            16 * 1024 * 1024,
        )
        .map_err(|_| Problem::Daemon)?;
        if response.status != 200 {
            return Err(Problem::Daemon);
        }
        let items: Vec<serde_json::Value> =
            serde_json::from_slice(&response.body).map_err(|_| Problem::Daemon)?;
        for item in items {
            let value = item[field].as_str().ok_or(Problem::Daemon)?;
            if !idle.contains(&value) {
                return Err(Problem::Active);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    fn probe(responses: &'static [&str]) -> Result<(), Problem> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for i in 0..=responses.len() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let headers = reader
                    .by_ref()
                    .lines()
                    .map(Result::unwrap)
                    .take_while(|line| !line.is_empty())
                    .collect::<Vec<_>>();
                assert_eq!(
                    headers[0],
                    [
                        "POST /api/auth/adoption-proof HTTP/1.1",
                        "GET /api/missions HTTP/1.1",
                        "GET /api/agents?include_archived=true HTTP/1.1",
                        "GET /api/threads HTTP/1.1",
                    ][i]
                );
                let body = if i == 0 {
                    assert!(!headers.join("").contains("Bearer"));
                    let len = headers
                        .iter()
                        .find_map(|line| line.strip_prefix("Content-Length: "))
                        .unwrap();
                    let mut bytes = vec![0; len.parse().unwrap()];
                    reader.read_exact(&mut bytes).unwrap();
                    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let nonce = request["nonce"].as_str().unwrap();
                    serde_json::json!({"service": "opensui-server", "version": "1.0.0",
                        "nonce": nonce, "proof": daemon::adoption_proof_hex("test-token", nonce)})
                    .to_string()
                } else {
                    assert!(headers
                        .iter()
                        .any(|h| h == "Authorization: Bearer test-token"));
                    responses[i - 1].to_owned()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let result = check_loopback(&origin, "test-token");
        worker.join().unwrap();
        result
    }

    #[test]
    fn require_authenticated_idle_missions_agents_and_threads() {
        assert_eq!(
            probe(&[
                r#"[{"status":"PAUSED"}]"#,
                r#"[{"status":"IDLE"}]"#,
                r#"[{"work_state":"result_available"}]"#
            ]),
            Ok(())
        );
        assert_eq!(probe(&[r#"[{"status":"ACTIVE"}]"#]), Err(Problem::Active));
        assert_eq!(
            probe(&["[]", r#"[{"status":"CODING"}]"#]),
            Err(Problem::Active)
        );
        assert_eq!(
            probe(&["[]", "[]", r#"[{"work_state":"working"}]"#]),
            Err(Problem::Active)
        );
        assert_eq!(probe(&["[]", "[]", "[{}]"]), Err(Problem::Daemon));
        assert_eq!(
            check_loopback("https://example.invalid", "test-token"),
            Err(Problem::Daemon)
        );
    }
}
