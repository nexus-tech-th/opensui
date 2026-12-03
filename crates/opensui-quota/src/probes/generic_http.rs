use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{ProviderQuotaProbe, QuotaProbeInput, QuotaProbeOutput};
use crate::types::{ProbeEvidence, QuotaSnapshot, ResetCreditOption, ResetCredits};

use super::util;

/// T3-compatible Generic HTTP Quota Source v1 client.
///
/// Expected schema:
/// `{version:1, accounts:[{id,label,providerInstanceId,windows:[...] }]}`
pub struct GenericHttpQuotaProbe {
    client: reqwest::Client,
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
        Self {
            client: reqwest::Client::new(),
            endpoint_url,
        }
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
            self.client
                .get(endpoint)
                .timeout(std::time::Duration::from_secs(8))
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?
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
}
