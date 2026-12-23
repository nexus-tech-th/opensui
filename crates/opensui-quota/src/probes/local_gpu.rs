use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::error::QuotaResult;
use crate::probe::{ProviderQuotaProbe, QuotaProbeInput, QuotaProbeOutput};
use crate::types::{ProbeEvidence, QuotaSnapshot, QuotaUnit, QuotaWindow, QuotaWindowKind};

use super::util;

/// Local GPU/capacity probe for Ollama and vLLM. These systems do not have dollar
/// quota; pressure is normalized into percent windows so the same router evidence
/// model can reason about capacity without treating local models as magically infinite.
pub struct LocalGpuProbe {
    client: reqwest::Client,
}

impl std::fmt::Debug for LocalGpuProbe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalGpuProbe")
            .finish_non_exhaustive()
    }
}

impl Default for LocalGpuProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalGpuProbe {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .connect_timeout(std::time::Duration::from_secs(2))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }

    pub fn parse_ollama_ps(
        payload: &Value,
        account_id: &str,
        checked_at: DateTime<Utc>,
        total_memory_bytes: Option<f64>,
    ) -> QuotaSnapshot {
        let models = payload
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut used_vram = 0.0;
        let mut loaded_model_ids = Vec::new();
        for model in &models {
            if let Some(name) = util::string_at(model, &["name", "model"]) {
                loaded_model_ids.push(name);
            }
            used_vram += util::f64_at(model, &["size_vram", "sizeVram", "size_vram_bytes"])
                .or_else(|| util::f64_at(model, &["size"]))
                .unwrap_or(0.0);
        }
        let total = total_memory_bytes.or_else(|| {
            util::f64_at(
                payload,
                &[
                    "total_memory_bytes",
                    "totalMemoryBytes",
                    "total_vram_bytes",
                    "totalVramBytes",
                ],
            )
        });
        let memory_percent = total
            .filter(|total| *total > 0.0)
            .map(|total| used_vram / total * 100.0)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let windows = vec![
            QuotaWindow {
                id: "gpu_memory_pressure".into(),
                kind: QuotaWindowKind::Other,
                label: "GPU memory pressure".into(),
                used_percent: memory_percent,
                resets_at: None,
                window_duration_mins: None,
                model_ids: Some(loaded_model_ids.clone()),
                provider_ids: None,
                unit: QuotaUnit::PercentOnly,
                used_amount: Some(used_vram),
                limit_amount: total,
            },
            QuotaWindow {
                id: "loaded_model_count".into(),
                kind: QuotaWindowKind::Other,
                label: "Loaded model count".into(),
                used_percent: (loaded_model_ids.len() as f64 * 20.0).clamp(0.0, 100.0),
                resets_at: None,
                window_duration_mins: None,
                model_ids: Some(loaded_model_ids),
                provider_ids: None,
                unit: QuotaUnit::PercentOnly,
                used_amount: Some(models.len() as f64),
                limit_amount: Some(5.0),
            },
        ];
        QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows,
            reset_credits: None,
            zero_spend_cap: false,
            evidence: ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        }
    }

    pub fn parse_vllm_metrics(
        metrics: &str,
        account_id: &str,
        checked_at: DateTime<Utc>,
    ) -> QuotaSnapshot {
        let values = parse_prometheus_metrics(metrics);
        let cache_usage = first_metric(
            &values,
            &[
                "vllm:gpu_cache_usage_perc",
                "vllm_gpu_cache_usage_perc",
                "gpu_cache_usage_perc",
            ],
        )
        .map(|value| if value <= 1.0 { value * 100.0 } else { value })
        .unwrap_or(0.0)
        .clamp(0.0, 100.0);
        let running = first_metric(
            &values,
            &[
                "vllm:num_requests_running",
                "vllm_num_requests_running",
                "num_requests_running",
            ],
        )
        .unwrap_or(0.0);
        let waiting = first_metric(
            &values,
            &[
                "vllm:num_requests_waiting",
                "vllm_num_requests_waiting",
                "num_requests_waiting",
            ],
        )
        .unwrap_or(0.0);
        let queue_pressure = if waiting <= 0.0 {
            0.0
        } else if running <= 0.0 {
            100.0
        } else {
            (waiting / (waiting + running) * 100.0).clamp(0.0, 100.0)
        };
        QuotaSnapshot {
            provider_account_id: account_id.to_string(),
            checked_at,
            windows: vec![
                QuotaWindow {
                    id: "gpu_cache_pressure".into(),
                    kind: QuotaWindowKind::Other,
                    label: "GPU cache pressure".into(),
                    used_percent: cache_usage,
                    resets_at: None,
                    window_duration_mins: None,
                    model_ids: None,
                    provider_ids: None,
                    unit: QuotaUnit::PercentOnly,
                    used_amount: Some(cache_usage),
                    limit_amount: Some(100.0),
                },
                QuotaWindow {
                    id: "queue_depth".into(),
                    kind: QuotaWindowKind::Other,
                    label: "Queue depth pressure".into(),
                    used_percent: queue_pressure,
                    resets_at: None,
                    window_duration_mins: None,
                    model_ids: None,
                    provider_ids: None,
                    unit: QuotaUnit::PercentOnly,
                    used_amount: Some(waiting),
                    limit_amount: None,
                },
            ],
            reset_credits: None,
            zero_spend_cap: false,
            evidence: ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        }
    }
}

fn parse_prometheus_metrics(metrics: &str) -> Vec<(String, f64)> {
    metrics
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let value = parts.next()?.parse::<f64>().ok()?;
            let name = name.split('{').next().unwrap_or(name).to_string();
            Some((name, value))
        })
        .collect()
}

fn first_metric(values: &[(String, f64)], names: &[&str]) -> Option<f64> {
    names.iter().find_map(|wanted| {
        values
            .iter()
            .find(|(name, _)| name == wanted)
            .map(|(_, value)| *value)
    })
}

#[async_trait]
impl ProviderQuotaProbe for LocalGpuProbe {
    fn kind(&self) -> &'static str {
        "local-gpu"
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        let checked_at = Utc::now();
        if let Some(encoded) = input.instance_environment.get("ollama_ps_json") {
            let payload: Value = serde_json::from_str(encoded)?;
            let total_memory = input
                .instance_environment
                .get("gpu_total_memory_bytes")
                .and_then(|value| value.parse::<f64>().ok());
            return Ok(QuotaProbeOutput::new(Self::parse_ollama_ps(
                &payload,
                &input.provider_account.id,
                checked_at,
                total_memory,
            )));
        }
        if let Some(metrics) = input.instance_environment.get("vllm_metrics_text") {
            return Ok(QuotaProbeOutput::new(Self::parse_vllm_metrics(
                metrics,
                &input.provider_account.id,
                checked_at,
            )));
        }
        if let Some(url) = util::env_value(
            &input.instance_environment,
            &[
                "ollama_url",
                "OLLAMA_URL",
                "OPENSUI_OLLAMA_URL",
                "OLLAMA_HOST",
            ],
        ) {
            let url = if url.starts_with("http://") || url.starts_with("https://") {
                url
            } else {
                format!("http://{url}")
            };
            let payload = self
                .client
                .get(format!("{}/api/ps", url.trim_end_matches('/')))
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?;
            let total_memory = input
                .instance_environment
                .get("gpu_total_memory_bytes")
                .and_then(|value| value.parse::<f64>().ok());
            return Ok(QuotaProbeOutput::new(Self::parse_ollama_ps(
                &payload,
                &input.provider_account.id,
                checked_at,
                total_memory,
            )));
        }
        if let Some(url) = util::env_value(
            &input.instance_environment,
            &["vllm_metrics_url", "VLLM_METRICS_URL"],
        ) {
            let metrics = self
                .client
                .get(url)
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            return Ok(QuotaProbeOutput::new(Self::parse_vllm_metrics(
                &metrics,
                &input.provider_account.id,
                checked_at,
            )));
        }
        Ok(QuotaProbeOutput::new(util::unavailable_snapshot(
            &input.provider_account.id,
            ProbeEvidence::Unavailable,
            "unsupported",
            Some("no Ollama/vLLM local endpoint or fixture supplied".into()),
            checked_at,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vllm_gpu_pressure_and_queue() {
        let snapshot = LocalGpuProbe::parse_vllm_metrics(
            "vllm:gpu_cache_usage_perc 0.82\nvllm:num_requests_running 2\nvllm:num_requests_waiting 2\n",
            "local",
            Utc::now(),
        );
        assert_eq!(snapshot.windows[0].used_percent, 82.0);
        assert_eq!(snapshot.windows[1].used_percent, 50.0);
    }

    #[test]
    fn parses_ollama_memory_pressure() {
        let payload = serde_json::json!({"models":[{"name":"qwen", "size_vram": 4_000_000_000.0}]});
        let snapshot =
            LocalGpuProbe::parse_ollama_ps(&payload, "local", Utc::now(), Some(8_000_000_000.0));
        assert_eq!(snapshot.windows[0].used_percent, 50.0);
    }
}
