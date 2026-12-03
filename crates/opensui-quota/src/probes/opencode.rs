use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{ProviderQuotaProbe, QuotaProbeInput, QuotaProbeOutput};
use crate::types::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindowKind};

use super::util;

/// OpenCode Go and OpenCode Console quota parser/probe.
#[derive(Debug, Default)]
pub struct OpenCodeQuotaProbe;

impl OpenCodeQuotaProbe {
    pub fn new() -> Self {
        Self
    }

    pub fn parse_go_usage_payload(
        payload: &Value,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<QuotaSnapshot> {
        let mut windows = Vec::new();
        for (key, id, label) in [
            ("rolling", "go_rolling", "Go rolling"),
            ("weekly", "go_weekly", "Go weekly"),
            ("monthly", "go_monthly", "Go monthly"),
        ] {
            if let Some(value) = payload.get(key) {
                if let Some(window) = util::window_from_value(id, label, None, value) {
                    windows.push(window);
                }
            }
        }
        if windows.is_empty() {
            return Err(QuotaError::InvalidInput(
                "OpenCode Go usage payload contained no rolling/weekly/monthly windows".into(),
            ));
        }
        Ok(QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows,
            reset_credits: None,
            zero_spend_cap: false,
            evidence: ProbeEvidence::OAuthEndpoint,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        })
    }

    pub fn parse_console_usage_payload(
        payload: &Value,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaResult<QuotaSnapshot> {
        let mut windows = Vec::new();
        let budgets = payload
            .get("budgets")
            .and_then(Value::as_array)
            .or_else(|| payload.get("data").and_then(Value::as_array));
        if let Some(budgets) = budgets {
            for (index, budget) in budgets.iter().enumerate() {
                let scope = util::string_at(budget, &["scope"]).unwrap_or_else(|| "shared".into());
                let coverage_models =
                    util::string_list_at(budget, &["models", "model_ids", "modelIds"]);
                let base_id = util::string_at(budget, &["id", "budget_id", "budgetId"])
                    .unwrap_or_else(|| format!("console_budget_{index}"));
                let label = util::string_at(budget, &["label", "name"])
                    .unwrap_or_else(|| format!("Console {scope} budget"));
                let used_amount = util::f64_at(
                    budget,
                    &[
                        "used",
                        "used_amount",
                        "usedAmount",
                        "spend",
                        "spend_usd",
                        "spendUsd",
                    ],
                );
                let limit_amount = util::f64_at(
                    budget,
                    &[
                        "limit",
                        "limit_amount",
                        "limitAmount",
                        "budget",
                        "budget_usd",
                        "budgetUsd",
                    ],
                );
                let computed_percent = match (used_amount, limit_amount) {
                    (Some(used), Some(limit)) if limit > 0.0 => Some(used / limit * 100.0),
                    _ => None,
                };
                let mut synthetic = budget.clone();
                if let Some(percent) = computed_percent {
                    synthetic["used_percent"] = serde_json::json!(percent);
                }
                if let Some(mut window) =
                    util::window_from_value(&base_id, &label, None, &synthetic)
                {
                    window.kind = QuotaWindowKind::BillingPeriod;
                    window.unit = QuotaUnit::Usd;
                    window.used_amount = used_amount.or(window.used_amount);
                    window.limit_amount = limit_amount.or(window.limit_amount);
                    window.model_ids = coverage_models.clone().or(window.model_ids);
                    windows.push(window);
                }

                // Per-model budget rows are deliberately separated so routing can avoid
                // a constrained model even when the workspace-level budget has headroom.
                if let Some(models) = budget.get("models").and_then(Value::as_array) {
                    for model in models.iter().filter_map(Value::as_str) {
                        if let Some(per_model) = budget
                            .get("per_model")
                            .or_else(|| budget.get("perModel"))
                            .and_then(|v| v.get(model))
                        {
                            let mut synthetic = per_model.clone();
                            if synthetic.get("used_percent").is_none() {
                                let used = util::f64_at(per_model, &["used", "spend"]);
                                let limit = util::f64_at(per_model, &["limit", "budget"]);
                                if let (Some(used), Some(limit)) = (used, limit) {
                                    if limit > 0.0 {
                                        synthetic["used_percent"] =
                                            serde_json::json!(used / limit * 100.0);
                                    }
                                }
                            }
                            if let Some(mut window) = util::window_from_value(
                                &format!("{base_id}_{model}"),
                                &format!("{label} · {model}"),
                                None,
                                &synthetic,
                            ) {
                                window.kind = QuotaWindowKind::BillingPeriod;
                                window.unit = QuotaUnit::Usd;
                                window.model_ids = Some(vec![model.to_string()]);
                                windows.push(window);
                            }
                        }
                    }
                }
            }
        }
        if windows.is_empty() {
            return Err(QuotaError::InvalidInput(
                "OpenCode Console payload contained no recognizable budgets".into(),
            ));
        }
        Ok(QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows,
            reset_credits: None,
            zero_spend_cap: util::bool_at(payload, &["zero_spend_cap", "zeroSpendCap"])
                .unwrap_or(false),
            evidence: ProbeEvidence::OAuthEndpoint,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        })
    }
}

#[async_trait]
impl ProviderQuotaProbe for OpenCodeQuotaProbe {
    fn kind(&self) -> &'static str {
        "opencode"
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let checked_at = Utc::now();
        if let Some(encoded) = input.instance_environment.get("opencode_go_usage_json") {
            let payload: Value = serde_json::from_str(encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_go_usage_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        if let Some(encoded) = input
            .instance_environment
            .get("opencode_console_usage_json")
        {
            let payload: Value = serde_json::from_str(encoded)?;
            return Ok(QuotaProbeOutput::new(Self::parse_console_usage_payload(
                &payload,
                &input.provider_account.id,
                checked_at,
            )?));
        }
        Ok(QuotaProbeOutput::new(util::unavailable_snapshot(
            &input.provider_account.id,
            ProbeEvidence::Unavailable,
            "unsupported",
            Some("no OpenCode Go/Console usage payload supplied".into()),
            checked_at,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_go_rolling_weekly_monthly() {
        let payload = serde_json::json!({
            "rolling": {"usedPercent": 20, "windowDurationMins": 300, "resetsAt": "2030-01-01T00:00:00Z"},
            "weekly": {"usedPercent": 40, "windowDurationMins": 10080},
            "monthly": {"usedPercent": 55, "windowDurationMins": 43200}
        });
        let snapshot =
            OpenCodeQuotaProbe::parse_go_usage_payload(&payload, "acct", Utc::now()).unwrap();
        assert_eq!(snapshot.windows.len(), 3);
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.kind == QuotaWindowKind::Weekly));
    }

    #[test]
    fn parses_console_budget_and_model_scope() {
        let payload = serde_json::json!({
            "budgets": [{
                "id": "ws1", "scope": "shared", "label": "Workspace", "spendUsd": 25.0, "budgetUsd": 100.0,
                "models": ["gpt-5"],
                "perModel": {"gpt-5": {"spend": 9.0, "limit": 10.0}}
            }]
        });
        let snapshot =
            OpenCodeQuotaProbe::parse_console_usage_payload(&payload, "acct", Utc::now()).unwrap();
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.used_percent == 25.0));
        assert!(snapshot
            .windows
            .iter()
            .any(|window| window.id == "ws1_gpt-5" && window.used_percent == 90.0));
    }
}
