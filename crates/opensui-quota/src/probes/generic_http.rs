use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use url::Url;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{ProviderQuotaProbe, QuotaProbeInput, QuotaProbeOutput};
use crate::types::{ProbeEvidence, QuotaSnapshot, ResetCreditOption, ResetCredits};

use super::util;

/// T3-compatible Generic HTTP Quota Source v1 client.
///
/// Expected schema:
/// `{version:1, accounts:[{id,label,providerInstanceId,windows:[...] }]}`
pub struct GenericHttpQuotaProbe {
    endpoint_url: Option<String>,
}

impl std::fmt::Debug for GenericHttpQuotaProbe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GenericHttpQuotaProbe")
            .field("endpoint_url", &self.endpoint_url)
            .finish_non_exhaustive()
    }
}

impl Default for GenericHttpQuotaProbe {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GenericHttpQuotaProbe {
    pub fn new(endpoint_url: Option<String>) -> Self {
        Self { endpoint_url }
    }

    /// Validates an external quota URL against SSRF rules (OWASP A01 / API7):
    /// requires HTTPS, forbids embedded credentials, rejects local/internal
    /// hostnames and non-globally-routable IP literals.
    pub fn validate_endpoint_url(raw: &str) -> QuotaResult<Url> {
        let parsed = Url::parse(raw.trim()).map_err(|err| {
            QuotaError::InvalidInput(format!("invalid generic quota endpoint URL: {err}"))
        })?;
        if parsed.scheme() != "https" {
            return Err(QuotaError::InvalidInput(
                "generic quota endpoint URL must use https".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(QuotaError::InvalidInput(
                "generic quota endpoint URL must not include credentials".into(),
            ));
        }
        let host = parsed.host().ok_or_else(|| {
            QuotaError::InvalidInput("generic quota endpoint URL missing host".into())
        })?;
        match host {
            url::Host::Ipv4(v4) => {
                if is_blocked_ip(IpAddr::V4(v4)) {
                    return Err(QuotaError::InvalidInput(
                        "generic quota endpoint IP is not globally routable".into(),
                    ));
                }
            }
            url::Host::Ipv6(v6) => {
                if is_blocked_ip(IpAddr::V6(v6)) {
                    return Err(QuotaError::InvalidInput(
                        "generic quota endpoint IP is not globally routable".into(),
                    ));
                }
            }
            url::Host::Domain(domain) => {
                let lower = domain.trim_end_matches('.').to_ascii_lowercase();
                if lower.is_empty()
                    || lower == "localhost"
                    || lower.ends_with(".localhost")
                    || lower.ends_with(".local")
                    || lower.ends_with(".internal")
                    || lower == "metadata.google.internal"
                {
                    return Err(QuotaError::InvalidInput(
                        "generic quota endpoint host is blocked by SSRF policy".into(),
                    ));
                }
            }
        }
        Ok(parsed)
    }

    async fn resolve_and_validate_addrs(url: &Url) -> QuotaResult<(String, Vec<SocketAddr>)> {
        let host = url
            .host_str()
            .ok_or_else(|| QuotaError::InvalidInput("generic quota URL missing host".into()))?
            .trim_matches(|c| c == '[' || c == ']')
            .to_string();
        let port = url.port_or_known_default().unwrap_or(443);
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| QuotaError::Unavailable("quota endpoint DNS resolution failed".into()))?
            .collect();
        if addrs.is_empty() {
            return Err(QuotaError::Unavailable(
                "quota endpoint DNS returned no addresses".into(),
            ));
        }
        for addr in &addrs {
            if is_blocked_ip(addr.ip()) {
                return Err(QuotaError::InvalidInput(
                    "generic quota endpoint resolved to a non-public IP address".into(),
                ));
            }
        }
        Ok((host, addrs))
    }

    pub fn parse_v1_payload(
        payload: &Value,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<Vec<QuotaSnapshot>> {
        if payload.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(QuotaError::InvalidInput(
                "generic quota source must use schema version 1".into(),
            ));
        }
        let accounts = payload
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                QuotaError::InvalidInput("generic quota payload has no accounts".into())
            })?;
        let mut snapshots = Vec::new();
        for account in accounts {
            let account_id = util::string_at(account, &["id", "account_id", "accountId"])
                .ok_or_else(|| {
                    QuotaError::InvalidInput("generic quota account missing id".into())
                })?;
            let mut windows = Vec::new();
            if let Some(items) = account.get("windows").and_then(Value::as_array) {
                for (index, item) in items.iter().enumerate() {
                    let id =
                        util::string_at(item, &["id"]).unwrap_or_else(|| format!("window_{index}"));
                    let label = util::string_at(item, &["label"]).unwrap_or_else(|| id.clone());
                    if let Some(window) = util::window_from_value(&id, &label, None, item) {
                        windows.push(window);
                    }
                }
            }
            snapshots.push(QuotaSnapshot {
                provider_account_id: account_id,
                checked_at,
                windows,
                reset_credits: parse_reset_credits(
                    account
                        .get("reset_credits")
                        .or_else(|| account.get("resetCredits")),
                ),
                zero_spend_cap: util::bool_at(account, &["zero_spend_cap", "zeroSpendCap"])
                    .unwrap_or(false),
                evidence: ProbeEvidence::HttpExternal,
                staleness_seconds: 0,
                unavailable: None,
                raw_hash: None,
            });
        }
        Ok(snapshots)
    }

    fn select_account_snapshot(
        mut snapshots: Vec<QuotaSnapshot>,
        input: &QuotaProbeInput,
    ) -> Option<QuotaSnapshot> {
        if snapshots.len() == 1 {
            return snapshots.pop();
        }
        let wanted = &input.provider_account.id;
        snapshots
            .iter()
            .position(|snapshot| snapshot.provider_account_id == *wanted)
            .map(|index| snapshots.remove(index))
            .or_else(|| snapshots.into_iter().next())
    }
}

fn parse_reset_credits(value: Option<&Value>) -> Option<ResetCredits> {
    let value = value?;
    let options = value
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(ResetCreditOption {
                        id: util::string_at(item, &["id"])?,
                        label: util::string_at(item, &["label"])
                            .unwrap_or_else(|| "Reset credit".into()),
                        count: util::f64_at(item, &["count"]).unwrap_or(1.0) as u32,
                        expires_at: util::datetime_at(item, &["expires_at", "expiresAt"]),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(ResetCredits {
        available_count: util::f64_at(value, &["available_count", "availableCount"]).unwrap_or(0.0)
            as u32,
        next_expires_at: util::datetime_at(value, &["next_expires_at", "nextExpiresAt"]),
        next_credit_id: util::string_at(value, &["next_credit_id", "nextCreditId"]),
        options,
    })
}

#[async_trait]
impl ProviderQuotaProbe for GenericHttpQuotaProbe {
    fn kind(&self) -> &'static str {
        "generic-http"
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let checked_at = Utc::now();
        let payload = if let Some(encoded) = input
            .instance_environment
            .get("generic_quota_response_json")
        {
            serde_json::from_str::<Value>(encoded)?
        } else {
            if input.cheap_local_only {
                return Ok(QuotaProbeOutput::new(util::unavailable_snapshot(
                    &input.provider_account.id,
                    ProbeEvidence::Unavailable,
                    "cheap_local_only",
                    Some("external quota endpoint call skipped by cheap-local policy".into()),
                    checked_at,
                )));
            }
            let endpoint = input
                .instance_environment
                .get("generic_quota_url")
                .cloned()
                .or_else(|| self.endpoint_url.clone())
                .ok_or_else(|| {
                    QuotaError::Unavailable("no generic quota endpoint configured".into())
                })?;
            let validated_url = Self::validate_endpoint_url(&endpoint)?;
            let (host, addrs) = Self::resolve_and_validate_addrs(&validated_url).await?;
            let pinned_client = reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .connect_timeout(Duration::from_secs(4))
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(&host, &addrs)
                .build()
                .map_err(|_| {
                    QuotaError::Unavailable(
                        "failed to build DNS-pinned HTTP client for quota endpoint".into(),
                    )
                })?;
            let resp = pinned_client
                .get(validated_url)
                .send()
                .await
                .map_err(|_| QuotaError::Unavailable("generic quota HTTP request failed".into()))?;
            if !resp.status().is_success() {
                return Err(QuotaError::Unavailable(format!(
                    "generic quota endpoint returned HTTP {}",
                    resp.status().as_u16()
                )));
            }
            const MAX_QUOTA_BODY_BYTES: usize = 256 * 1024;
            if resp
                .content_length()
                .is_some_and(|len| len > MAX_QUOTA_BODY_BYTES as u64)
            {
                return Err(QuotaError::InvalidInput(
                    "generic quota response exceeds 256 KiB limit".into(),
                ));
            }
            let body = resp
                .bytes()
                .await
                .map_err(|_| QuotaError::Unavailable("failed to read generic quota response".into()))?;
            if body.len() > MAX_QUOTA_BODY_BYTES {
                return Err(QuotaError::InvalidInput(
                    "generic quota response exceeds 256 KiB limit".into(),
                ));
            }
            serde_json::from_slice::<Value>(&body)?
        };
        let snapshots = Self::parse_v1_payload(&payload, checked_at)?;
        let Some(mut snapshot) = Self::select_account_snapshot(snapshots, &input) else {
            return Err(QuotaError::InvalidInput(
                "generic quota payload contained no usable account".into(),
            ));
        };
        // Preserve the control-plane account identity; external ids select the account but do
        // not overwrite it or accidentally label data from a different login.
        snapshot.provider_account_id = input.provider_account.id.clone();
        Ok(QuotaProbeOutput::new(snapshot))
    }
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            octets[0] == 0
                || v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // IETF protocol assignments: 192.0.0.0/24
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                // Carrier-grade NAT (RFC 6598): 100.64.0.0/10
                || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
                // Benchmarking (RFC 2544): 198.18.0.0/15
                || (octets[0] == 198 && (octets[1] & 0b1111_1110) == 18)
                // Reserved future use: 240.0.0.0/4
                || octets[0] >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            let segments = v6.segments();
            // Deprecated IPv4-compatible (::/96) and IPv4-translated (::ffff:0:0:0/96)
            if segments[0..6] == [0, 0, 0, 0, 0, 0]
                || segments[0..6] == [0, 0, 0, 0, 0xffff, 0]
            {
                return true;
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // NAT64 well-known (64:ff9b::/96) and local-use (64:ff9b:1::/48)
                || (segments[0] == 0x0064 && segments[1] == 0xff9b)
                // 6to4 (2002::/16) — can embed arbitrary IPv4 private addresses
                || segments[0] == 0x2002
                // Teredo (2001::/32) — tunneling
                || (segments[0] == 0x2001 && segments[1] == 0x0000)
                // Unique local addresses: fc00::/7
                || (segments[0] & 0xfe00) == 0xfc00
                // Link-local unicast: fe80::/10
                || (segments[0] & 0xffc0) == 0xfe80
                // Documentation: 2001:db8::/32
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_t3_compatible_v1_schema() {
        let payload = serde_json::json!({
            "version": 1,
            "accounts": [{
                "id": "acct", "label": "Team",
                "windows": [{"id":"monthly", "label":"Monthly", "usedPercent": 42, "resetsAt":"2030-02-01T00:00:00Z"}],
                "resetCredits": {"availableCount": 2, "nextCreditId": "credit-1"}
            }]
        });
        let snapshots = GenericHttpQuotaProbe::parse_v1_payload(&payload, Utc::now()).unwrap();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].windows[0].used_percent, 42.0);
        assert_eq!(
            snapshots[0].reset_credits.as_ref().unwrap().available_count,
            2
        );
    }

    #[test]
    fn blocks_ssrf_quota_endpoints() {
        for blocked in [
            "http://example.com/quota",
            "file:///etc/passwd",
            "https://localhost/quota",
            "https://foo.localhost/quota",
            "https://service.internal/quota",
            "https://printer.local/quota",
            "https://127.0.0.1/quota",
            "https://0.0.0.1/quota",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/quota",
            "https://172.16.0.1/quota",
            "https://192.0.0.1/quota",
            "https://192.168.1.1/quota",
            "https://100.64.0.1/quota",
            "https://[::1]/quota",
            "https://[::127.0.0.1]/quota",
            "https://[::ffff:169.254.169.254]/quota",
            "https://[::ffff:0:127.0.0.1]/quota",
            "https://[64:ff9b::127.0.0.1]/quota",
            "https://[2002:7f00:0001::1]/quota",
            "https://[2001::1]/quota",
            "https://[fe80::1]/quota",
            "https://[fc00::1]/quota",
            "https://user:pass@example.com/quota",
        ] {
            assert!(
                GenericHttpQuotaProbe::validate_endpoint_url(blocked).is_err(),
                "expected SSRF guard to reject {blocked}"
            );
        }

        assert!(GenericHttpQuotaProbe::validate_endpoint_url(
            "https://quota.example.com/v1/usage"
        )
        .is_ok());
    }
}
