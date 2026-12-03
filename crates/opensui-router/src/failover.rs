use opensui_quota::FailureClass;
use serde::{Deserialize, Serialize};

use crate::types::BackupTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailoverKind {
    BeforeWork,
    ContinueWork,
    WaitForReset,
    NoViableBackup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailoverPlan {
    pub kind: FailoverKind,
    pub backup: Option<BackupTarget>,
    pub requires_portable_handoff: bool,
    pub message: String,
}

/// Before-work failures can reuse the clean prompt. Continuation after real work
/// requires a Budgeted Portable Handoff and is allowed only for continuation-safe causes.
pub fn plan_failover(
    cause: FailureClass,
    work_started: bool,
    backup: Option<BackupTarget>,
    shared_quota_warning: bool,
) -> FailoverPlan {
    let continuation_safe = matches!(
        cause,
        FailureClass::Authentication
            | FailureClass::ProviderUnavailable
            | FailureClass::Network
            | FailureClass::Timeout
            | FailureClass::RateLimit
            | FailureClass::ProviderInternalError
    ) || (cause == FailureClass::UsageLimit && work_started);

    if let Some(backup) = backup {
        if !work_started {
            return FailoverPlan {
                kind: FailoverKind::BeforeWork,
                backup: Some(backup),
                requires_portable_handoff: false,
                message: "before-work failover: send the original clean prompt to backup".into(),
            };
        }
        if continuation_safe {
            return FailoverPlan {
                kind: FailoverKind::ContinueWork,
                backup: Some(backup),
                requires_portable_handoff: true,
                message:
                    "continue-work failover: send budgeted portable handoff plus work-step digest"
                        .into(),
            };
        }
    }

    let shared = if shared_quota_warning {
        " Models in one account can share one quota pool, so changing model within the same account may not help."
    } else {
        ""
    };
    FailoverPlan {
        kind: FailoverKind::NoViableBackup,
        backup: None,
        requires_portable_handoff: false,
        message: format!(
            "No backup model can take over now.{shared} Wait for reset, redeem a reset credit, choose another account/provider, or use a local model."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_viable_backup_mentions_shared_quota_escape_illusion() {
        let plan = plan_failover(FailureClass::UsageLimit, true, None, true);
        assert_eq!(plan.kind, FailoverKind::NoViableBackup);
        assert!(plan.message.contains("share one quota pool"));
    }
}
