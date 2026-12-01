use url::{Host, Url};

use crate::error::{ConnectError, ConnectResult};

/// Validate the relay endpoint exactly as the companion client does before connecting.
/// Remote relays must use secure websockets; plain websockets are confined to loopback.
/// Credentials are forbidden because a pairing QR may be displayed or photographed.
pub(crate) fn validate_relay_url(relay_url: &str) -> ConnectResult<()> {
    if relay_url.is_empty() || relay_url.chars().any(char::is_whitespace) {
        return Err(ConnectError::InvalidInput(
            "relay URL must not be empty or contain whitespace".to_string(),
        ));
    }
    let url = Url::parse(relay_url)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ConnectError::InvalidInput(
            "relay URL must not embed credentials".to_string(),
        ));
    }
    let loopback = match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if url.scheme() == "wss" || (url.scheme() == "ws" && loopback) {
        Ok(())
    } else {
        Err(ConnectError::RouteDowngrade)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_url_matrix_matches_companion_transport_rule() {
        for accepted in [
            "wss://relay.example/ws",
            "WSS://relay.example/ws",
            "ws://localhost:9000/ws",
            "ws://127.0.0.1:9000/ws",
            "ws://127.1:9000/ws",
            "ws://[::1]:9000/ws",
        ] {
            assert!(
                validate_relay_url(accepted).is_ok(),
                "expected accepted: {accepted}"
            );
        }
        for rejected in [
            "https://relay.example/ws",
            "http://localhost:9000/ws",
            "ftp://127.0.0.1/socket",
            "ws://relay.example/ws",
            "wss://user:pass@relay.example/ws",
            "wss://user@relay.example/ws",
            " wss://relay.example/ws",
            "wss://relay.example/ws ",
            "",
        ] {
            assert!(
                validate_relay_url(rejected).is_err(),
                "expected rejected: {rejected}"
            );
        }
    }

    #[test]
    fn insecure_transport_is_downgrade_and_credentials_are_invalid_input() {
        assert!(matches!(
            validate_relay_url("https://relay.example/ws"),
            Err(ConnectError::RouteDowngrade)
        ));
        assert!(matches!(
            validate_relay_url("ftp://127.0.0.1/socket"),
            Err(ConnectError::RouteDowngrade)
        ));
        assert!(matches!(
            validate_relay_url("wss://user:pass@relay.example/ws"),
            Err(ConnectError::InvalidInput(_))
        ));
    }
}
