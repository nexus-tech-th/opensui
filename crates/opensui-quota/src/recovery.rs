use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub const RESET_GRACE_SECONDS: i64 = 30;
pub const RECOVERY_OVERDUE_WINDOW_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryState {
    Armed,
    ResumeDue,
    Resumed,
    Cancelled,
    Failed,
    Expired,
}

impl RecoveryState {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Armed => "ARMED",
            Self::ResumeDue => "RESUME_DUE",
            Self::Resumed => "RESUMED",
            Self::Cancelled => "CANCELLED",
            Self::Failed => "FAILED",
            Self::Expired => "EXPIRED",
        }
    }

    pub fn from_db_str(value: &str) -> Self {
        match value {
            "RESUME_DUE" => Self::ResumeDue,
            "RESUMED" => Self::Resumed,
            "CANCELLED" => Self::Cancelled,
            "FAILED" => Self::Failed,
            "EXPIRED" => Self::Expired,
            _ => Self::Armed,
        }
    }
}

pub fn reset_component(reset_at: Option<DateTime<Utc>>) -> String {
    reset_at
        .map(|value| value.timestamp().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn arm_key(thread_id: &str, run_id: &str, reset_at: Option<DateTime<Utc>>) -> String {
    format!(
        "limit-arm:{thread_id}:{run_id}:{}",
        reset_component(reset_at)
    )
}

pub fn resume_key(thread_id: &str, run_id: &str, reset_at: Option<DateTime<Utc>>) -> String {
    format!(
        "limit-resume:{thread_id}:{run_id}:{}",
        reset_component(reset_at)
    )
}

/// A recovery becomes resumable only after provider reset plus the 30 second grace.
/// Arms overdue by more than 24 hours expire rather than firing stale work after clock skew.
pub fn recovery_state_at(
    reset_at: Option<DateTime<Utc>>,
    snooze_until: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> RecoveryState {
    let Some(reset_at) = reset_at else {
        return RecoveryState::Armed;
    };
    if now > reset_at + Duration::hours(RECOVERY_OVERDUE_WINDOW_HOURS) {
        return RecoveryState::Expired;
    }
    let due_at = match snooze_until {
        Some(snooze) if snooze > reset_at => snooze,
        _ => reset_at,
    } + Duration::seconds(RESET_GRACE_SECONDS);
    if now >= due_at {
        RecoveryState::ResumeDue
    } else {
        RecoveryState::Armed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_keys_and_grace_prevent_early_resume() {
        let now = Utc::now();
        let reset = now + Duration::seconds(10);
        assert_eq!(
            arm_key("thread", "run", Some(reset)),
            arm_key("thread", "run", Some(reset))
        );
        assert_ne!(
            arm_key("thread", "run", Some(reset)),
            resume_key("thread", "run", Some(reset))
        );
        assert_eq!(
            recovery_state_at(Some(reset), None, reset + Duration::seconds(29)),
            RecoveryState::Armed
        );
        assert_eq!(
            recovery_state_at(Some(reset), None, reset + Duration::seconds(30)),
            RecoveryState::ResumeDue
        );
    }
}
