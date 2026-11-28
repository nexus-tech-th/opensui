use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};
use url::{Host, Url};

pub const LOOPBACK_HTTP_TIMEOUT: Duration = Duration::from_millis(1500);
const LOOPBACK_HTTP_PER_OPERATION_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum LoopbackHttpError {
    #[error("loopback HTTP URL is invalid: {0}")]
    InvalidUrl(String),
    #[error("loopback HTTP scheme `{0}` is unsupported; use plain http on loopback")]
    UnsupportedScheme(String),
    #[error("loopback HTTP URL must include a host")]
    MissingHost,
    #[error("loopback HTTP host `{0}` is not loopback")]
    NonLoopbackHost(String),
    #[error("loopback HTTP host `{0}` did not resolve to a loopback address")]
    NoLoopbackAddress(String),
    #[error("failed to connect to loopback HTTP service: {0}")]
    Connect(#[source] io::Error),
    #[error("loopback HTTP request exceeded its wall-clock deadline")]
    DeadlineExceeded,
    #[error("failed to resolve loopback HTTP host: {0}")]
    Resolve(#[source] io::Error),
    #[error("loopback HTTP I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("loopback HTTP response is invalid: {0}")]
    InvalidResponse(String),
    #[error("loopback HTTP method is invalid")]
    InvalidMethod,
    #[error("bearer token cannot be represented as a safe HTTP header value")]
    InvalidBearerToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopbackHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl LoopbackHttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

pub fn get(url: &Url, timeout: Duration) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    request("GET", url, None, None, timeout)
}

pub fn post_empty(
    url: &Url,
    bearer_token: Option<&str>,
    timeout: Duration,
) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    request("POST", url, bearer_token, None, timeout)
}

pub fn request(
    method: &str,
    url: &Url,
    bearer_token: Option<&str>,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    request_with_response_limit(method, url, bearer_token, body, timeout, MAX_RESPONSE_BYTES)
}

pub fn request_with_response_limit(
    method: &str,
    url: &Url,
    bearer_token: Option<&str>,
    body: Option<&[u8]>,
    timeout: Duration,
    max_response_bytes: u64,
) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    validate_method(method)?;
    if let Some(token) = bearer_token {
        validate_bearer_token(token)?;
    }

    let deadline = WallClockDeadline::new(timeout);
    let addresses = loopback_socket_addrs(url)?;
    let mut last_connect_error = None;
    for address in addresses {
        let connect_timeout = deadline.operation_timeout()?;
        match TcpStream::connect_timeout(&address, connect_timeout) {
            Ok(stream) => {
                return exchange(
                    stream,
                    method,
                    url,
                    bearer_token,
                    body,
                    &deadline,
                    max_response_bytes,
                );
            }
            Err(error) if is_timeout_error(&error) => {
                return Err(LoopbackHttpError::DeadlineExceeded);
            }
            Err(error) => last_connect_error = Some(error),
        }
    }

    Err(LoopbackHttpError::Connect(
        last_connect_error.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no loopback address was available")
        }),
    ))
}

struct WallClockDeadline {
    deadline: Instant,
}

impl WallClockDeadline {
    fn new(total_timeout: Duration) -> Self {
        let started = Instant::now();
        Self {
            deadline: started.checked_add(total_timeout).unwrap_or(started),
        }
    }

    fn remaining(&self) -> Result<Duration, LoopbackHttpError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            Err(LoopbackHttpError::DeadlineExceeded)
        } else {
            Ok(remaining)
        }
    }

    fn operation_timeout(&self) -> Result<Duration, LoopbackHttpError> {
        Ok(self.remaining()?.min(LOOPBACK_HTTP_PER_OPERATION_TIMEOUT))
    }
}

fn is_timeout_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn map_io_error(error: io::Error) -> LoopbackHttpError {
    if is_timeout_error(&error) {
        LoopbackHttpError::DeadlineExceeded
    } else {
        LoopbackHttpError::Io(error)
    }
}

fn validate_method(method: &str) -> Result<(), LoopbackHttpError> {
    if method.is_empty()
        || !method
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(LoopbackHttpError::InvalidMethod);
    }
    Ok(())
}

fn validate_bearer_token(token: &str) -> Result<(), LoopbackHttpError> {
    if token.is_empty()
        || token
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(LoopbackHttpError::InvalidBearerToken);
    }
    Ok(())
}

fn loopback_socket_addrs(url: &Url) -> Result<Vec<SocketAddr>, LoopbackHttpError> {
    if url.scheme() != "http" {
        return Err(LoopbackHttpError::UnsupportedScheme(
            url.scheme().to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(LoopbackHttpError::InvalidUrl(
            "embedded credentials are not allowed".to_owned(),
        ));
    }
    let host = url.host().ok_or(LoopbackHttpError::MissingHost)?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| LoopbackHttpError::InvalidUrl("missing TCP port".to_owned()))?;

    match host {
        Host::Ipv4(address) if address.is_loopback() => {
            Ok(vec![SocketAddr::new(address.into(), port)])
        }
        Host::Ipv6(address) if address.is_loopback() => {
            Ok(vec![SocketAddr::new(address.into(), port)])
        }
        Host::Domain(domain) if domain.eq_ignore_ascii_case("localhost") => {
            let resolved = format!("{domain}:{port}")
                .to_socket_addrs()
                .map_err(LoopbackHttpError::Resolve)?
                .filter(|address| address.ip().is_loopback())
                .collect::<Vec<_>>();
            if resolved.is_empty() {
                Err(LoopbackHttpError::NoLoopbackAddress(domain.to_owned()))
            } else {
                Ok(resolved)
            }
        }
        Host::Ipv4(address) => Err(LoopbackHttpError::NonLoopbackHost(address.to_string())),
        Host::Ipv6(address) => Err(LoopbackHttpError::NonLoopbackHost(address.to_string())),
        Host::Domain(domain) => Err(LoopbackHttpError::NonLoopbackHost(domain.to_owned())),
    }
}

fn exchange(
    mut stream: TcpStream,
    method: &str,
    url: &Url,
    bearer_token: Option<&str>,
    body: Option<&[u8]>,
    deadline: &WallClockDeadline,
    max_response_bytes: u64,
) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    stream.set_nodelay(true)?;

    let body = body.unwrap_or(&[]);
    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: OpenSUI-Desktop/0.1\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n",
        method,
        request_target(url),
        authority_header(url),
        body.len()
    );
    if let Some(token) = bearer_token {
        request.push_str("Authorization: Bearer ");
        request.push_str(token);
        request.push_str("\r\n");
    }
    if !body.is_empty() {
        request.push_str("Content-Type: application/json\r\n");
    }
    request.push_str("\r\n");

    write_all_with_deadline(&mut stream, request.as_bytes(), deadline)?;
    write_all_with_deadline(&mut stream, body, deadline)?;
    stream.flush().map_err(map_io_error)?;

    let response_bytes = read_response_bytes(&mut stream, deadline, max_response_bytes)?;
    parse_response(&response_bytes)
}

fn write_all_with_deadline(
    stream: &mut TcpStream,
    bytes: &[u8],
    deadline: &WallClockDeadline,
) -> Result<(), LoopbackHttpError> {
    let mut written = 0;
    while written < bytes.len() {
        stream.set_write_timeout(Some(deadline.operation_timeout()?))?;
        match stream.write(&bytes[written..]) {
            Ok(0) => {
                return Err(LoopbackHttpError::Io(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "loopback HTTP connection closed while writing",
                )));
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(map_io_error(error)),
        }
    }
    Ok(())
}

fn read_response_bytes(
    stream: &mut TcpStream,
    deadline: &WallClockDeadline,
    max_response_bytes: u64,
) -> Result<Vec<u8>, LoopbackHttpError> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        if let Some((header_end, Some(content_length))) = response_header_info(&bytes) {
            let expected_len = header_end
                .checked_add(4)
                .and_then(|end| end.checked_add(content_length));
            let Some(expected_len) = expected_len else {
                return Err(response_too_large(max_response_bytes));
            };
            if expected_len as u64 > max_response_bytes {
                return Err(response_too_large(max_response_bytes));
            }
            if bytes.len() >= expected_len {
                bytes.truncate(expected_len);
                break;
            }
        }
        if bytes.len() as u64 > max_response_bytes {
            return Err(response_too_large(max_response_bytes));
        }

        stream.set_read_timeout(Some(deadline.operation_timeout()?))?;
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(map_io_error(error)),
        }
    }
    Ok(bytes)
}

fn response_header_info(bytes: &[u8]) -> Option<(usize, Option<usize>)> {
    let header_end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let header_text = std::str::from_utf8(&bytes[..header_end]).ok()?;
    let content_length = header_text.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("content-length") {
            return None;
        }
        value.trim().parse::<usize>().ok()
    });
    Some((header_end, content_length))
}

fn response_too_large(max_response_bytes: u64) -> LoopbackHttpError {
    LoopbackHttpError::InvalidResponse(format!(
        "response exceeded the {max_response_bytes} byte loopback safety limit"
    ))
}

fn request_target(url: &Url) -> String {
    let mut target = if url.path().is_empty() {
        "/".to_owned()
    } else {
        url.path().to_owned()
    };
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    target
}

fn authority_header(url: &Url) -> String {
    let host = match url.host() {
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => format!("[{address}]"),
        Some(Host::Domain(domain)) => domain.to_owned(),
        None => return String::new(),
    };
    if let Some(port) = url.port() {
        format!("{host}:{port}")
    } else {
        host
    }
}

fn parse_response(bytes: &[u8]) -> Result<LoopbackHttpResponse, LoopbackHttpError> {
    let header_end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| {
            LoopbackHttpError::InvalidResponse("missing header terminator".to_owned())
        })?;
    let header_text = std::str::from_utf8(&bytes[..header_end]).map_err(|_| {
        LoopbackHttpError::InvalidResponse("status line is not valid UTF-8".to_owned())
    })?;
    let status_line = header_text
        .lines()
        .next()
        .ok_or_else(|| LoopbackHttpError::InvalidResponse("missing status line".to_owned()))?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/") {
        return Err(LoopbackHttpError::InvalidResponse(format!(
            "unexpected status line `{status_line}`"
        )));
    }
    let status = parts
        .next()
        .and_then(|part| part.parse::<u16>().ok())
        .ok_or_else(|| {
            LoopbackHttpError::InvalidResponse(format!("missing numeric status in `{status_line}`"))
        })?;
    Ok(LoopbackHttpResponse {
        status,
        body: bytes[(header_end + 4)..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    fn capture_server(response: &'static [u8]) -> (u16, mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("loopback test listener binds");
        let port = listener
            .local_addr()
            .expect("listener address is available")
            .port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("test server accepts one request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout is set");
            let mut captured = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !captured.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream
                    .read(&mut buffer)
                    .expect("request bytes are readable");
                assert!(read > 0, "connection closed before headers completed");
                captured.extend_from_slice(&buffer[..read]);
            }
            tx.send(String::from_utf8_lossy(&captured).into_owned())
                .expect("captured request is sent to test");
            stream.write_all(response).expect("response is written");
        });
        (port, rx)
    }

    #[test]
    fn get_uses_loopback_http_and_parses_status_and_body() {
        let (port, rx) =
            capture_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let url = Url::parse(&format!("http://127.0.0.1:{port}/health")).expect("URL parses");
        let response = get(&url, Duration::from_millis(500)).expect("GET succeeds");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        let captured = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("request was captured");
        assert!(captured.starts_with("GET /health HTTP/1.1\r\n"));
        assert!(captured.contains("Connection: close\r\n"));
        assert!(!captured.contains("Authorization:"));
    }

    #[test]
    fn post_empty_sends_bearer_authorization_without_embedding_it_in_errors() {
        let (port, rx) = capture_server(
            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let url = Url::parse(&format!("http://127.0.0.1:{port}/api/agents/pause-all"))
            .expect("URL parses");
        let response = post_empty(&url, Some("unit-test-token"), Duration::from_millis(500))
            .expect("POST succeeds");
        assert!(response.is_success());
        let captured = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("request was captured");
        assert!(captured.starts_with("POST /api/agents/pause-all HTTP/1.1\r\n"));
        assert!(captured.contains("Authorization: Bearer unit-test-token\r\n"));
        assert!(captured.contains("Content-Length: 0\r\n"));
    }

    #[test]
    fn content_length_response_completes_without_waiting_for_connection_close() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("loopback test listener binds");
        let port = listener
            .local_addr()
            .expect("listener address is available")
            .port();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("test server accepts one request");
            let mut buffer = [0_u8; 1024];
            let _ = stream
                .read(&mut buffer)
                .expect("request bytes are readable");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .expect("response is written");
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
        });

        let url = Url::parse(&format!("http://127.0.0.1:{port}/health")).expect("URL parses");
        let response = get(&url, Duration::from_millis(500))
            .expect("a Content-Length response must complete before connection close");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        drop(release_tx);
        server.join().expect("test server exits");
    }

    #[test]
    fn non_loopback_hosts_are_refused_before_any_network_io() {
        let url = Url::parse("http://8.8.8.8:4310/health").expect("URL parses");
        assert!(matches!(
            get(&url, Duration::from_millis(10)),
            Err(LoopbackHttpError::NonLoopbackHost(_))
        ));
    }

    #[test]
    fn bearer_tokens_with_header_injection_are_refused_without_leaking_the_token() {
        let url = Url::parse("http://127.0.0.1:4310/api/agents/pause-all").expect("URL parses");
        let malicious = "first\r\nX-Injected: yes";
        let error = post_empty(&url, Some(malicious), Duration::from_millis(10))
            .expect_err("header injection must be rejected");
        assert!(matches!(error, LoopbackHttpError::InvalidBearerToken));
        assert!(!error.to_string().contains("X-Injected"));
    }
    #[test]
    fn slowloris_response_is_aborted_by_wall_clock_deadline() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("slowloris test listener binds");
        let port = listener
            .local_addr()
            .expect("listener address is available")
            .port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("slowloris server accepts");
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok" {
                if stream.write_all(&[*byte]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });

        let url = Url::parse(&format!("http://127.0.0.1:{port}/health")).expect("URL parses");
        let started = Instant::now();
        let error = get(&url, Duration::from_millis(250))
            .expect_err("slowloris response must hit the wall-clock deadline");
        let elapsed = started.elapsed();
        assert!(matches!(error, LoopbackHttpError::DeadlineExceeded));
        assert!(
            elapsed < Duration::from_millis(600),
            "slowloris request stalled for {elapsed:?}"
        );
        server.join().expect("slowloris test server exits");
    }

    #[test]
    fn response_limit_rejects_oversized_content_length_before_body_completes() {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .expect("oversized response test listener binds");
        let port = listener
            .local_addr()
            .expect("listener address is available")
            .port();
        let max_response_bytes = 16 * 1024_u64;
        let oversized = max_response_bytes + 1;
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("oversized server accepts");
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {oversized}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
        });

        let url = Url::parse(&format!("http://127.0.0.1:{port}/api/auth/adoption-proof"))
            .expect("URL parses");
        let error = request_with_response_limit(
            "GET",
            &url,
            None,
            None,
            Duration::from_millis(500),
            max_response_bytes,
        )
        .expect_err("oversized response must be rejected by the caller cap");
        assert!(matches!(
            error,
            LoopbackHttpError::InvalidResponse(ref message) if message.contains("16384")
        ));
        server.join().expect("oversized response test server exits");
    }
}
