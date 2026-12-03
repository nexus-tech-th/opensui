use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::types::{BurnRateProjection, PaceStatus, QuotaSnapshot};

type WindowPoint = (DateTime<Utc>, f64, Option<DateTime<Utc>>, Option<u32>);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BurnRateAnalyzer {
    /// EWMA smoothing factor in `(0, 1]`. Higher values react faster.
    pub alpha: f64,
}

impl Default for BurnRateAnalyzer {
    fn default() -> Self {
        Self { alpha: 0.35 }
    }
}

impl BurnRateAnalyzer {
    pub fn new(alpha: f64) -> Self {
        Self {
            alpha: alpha.clamp(0.01, 1.0),
        }
    }

    /// Compute provider-window EWMA burn, pace gap, and projected exhaustion.
    /// Negative deltas caused by resets are ignored; they are refills, not negative burn.
    pub fn analyze(
        &self,
        window_id: &str,
        snapshots: &[QuotaSnapshot],
        now: DateTime<Utc>,
    ) -> Option<BurnRateProjection> {
        let mut points: Vec<WindowPoint> = snapshots
            .iter()
            .filter_map(|snapshot| {
                snapshot
                    .windows
                    .iter()
                    .find(|window| window.id == window_id)
                    .map(|window| {
                        (
                            snapshot.checked_at,
                            window.used_percent.clamp(0.0, 100.0),
                            window.resets_at,
                            window.window_duration_mins,
                        )
                    })
            })
            .collect();
        points.sort_by_key(|point| point.0);
        let &(checked_at, used_percent, resets_at, duration_mins) = points.last()?;

        let mut ewma: Option<f64> = None;
        for pair in points.windows(2) {
            let (previous_at, previous_used, _, _) = pair[0];
            let (current_at, current_used, _, _) = pair[1];
            let minutes = (current_at - previous_at).num_seconds() as f64 / 60.0;
            if minutes <= 0.0 {
                continue;
            }
            let delta = current_used - previous_used;
            if delta <= 0.0 {
                continue;
            }
            let rate = delta / minutes;
            ewma = Some(match ewma {
                Some(old) => self.alpha * rate + (1.0 - self.alpha) * old,
                None => rate,
            });
        }
        let burn_rate = ewma.unwrap_or(0.0);

        let elapsed_share = match (duration_mins, resets_at) {
            (Some(duration), Some(reset)) if duration > 0 && reset > checked_at => {
                let total_ms = i64::from(duration) * 60_000;
                let remaining_ms = (reset - now).num_milliseconds().clamp(0, total_ms);
                Some(1.0 - remaining_ms as f64 / total_ms as f64)
            }
            _ => None,
        };
        let pace_gap = elapsed_share
            .map(|share| used_percent - share * 100.0)
            .unwrap_or(0.0);
        let pace_status = if pace_gap > 5.0 {
            PaceStatus::Ahead
        } else if pace_gap < -5.0 {
            PaceStatus::Under
        } else {
            PaceStatus::On
        };

        let projected_exhaustion_seconds = if burn_rate > 0.0 && used_percent < 100.0 {
            Some(((100.0 - used_percent) / burn_rate * 60.0).ceil() as i64)
        } else {
            None
        };
        let summary = match projected_exhaustion_seconds {
            Some(seconds) if seconds >= 90 => {
                format!(
                    "projected to hit limit in ~{}m at current burn",
                    seconds / 60
                )
            }
            Some(_) => "projected to hit limit in under a minute at current burn".to_string(),
            None => "no positive burn-rate projection available".to_string(),
        };

        Some(BurnRateProjection {
            window_id: window_id.to_string(),
            used_percent,
            burn_rate_percent_per_minute: burn_rate,
            pace_status,
            pace_gap_percent: pace_gap,
            projected_exhaustion_seconds,
            summary,
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::types::{ProbeEvidence, QuotaUnit, QuotaWindow, QuotaWindowKind};

    fn snap(at: DateTime<Utc>, used: f64) -> QuotaSnapshot {
        QuotaSnapshot {
            provider_account_id: "acct".into(),
            checked_at: at,
            windows: vec![QuotaWindow {
                id: "primary".into(),
                kind: QuotaWindowKind::Session,
                label: "Session".into(),
                used_percent: used,
                resets_at: Some(at + Duration::minutes(120)),
                window_duration_mins: Some(300),
                model_ids: None,
                provider_ids: None,
                unit: QuotaUnit::PercentOnly,
                used_amount: None,
                limit_amount: None,
            }],
            reset_credits: None,
            zero_spend_cap: false,
            evidence: ProbeEvidence::NativeExact,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        }
    }

    #[test]
    fn computes_positive_burn_without_going_negative_after_reset() {
        let now = Utc::now();
        let snapshots = vec![
            snap(now - Duration::minutes(20), 10.0),
            snap(now - Duration::minutes(10), 20.0),
            snap(now, 5.0), // reset/refill: ignored rather than negative burn
            snap(now, 15.0),
        ];
        let projection = BurnRateAnalyzer::default()
            .analyze("primary", &snapshots, now)
            .unwrap();
        assert!(projection.burn_rate_percent_per_minute >= 0.0);
        assert!(
            projection.summary.contains("projected")
                || projection.burn_rate_percent_per_minute == 0.0
        );
    }
}
