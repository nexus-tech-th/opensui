use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{MissionError, MissionResult};
use crate::mission::new_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TakeoverStatus {
    AgentControl,
    HandoffPending,
    HumanControl,
    ResumeReconciliation,
    Completed,
    Cancelled,
}

impl TakeoverStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentControl => "AGENT_CONTROL",
            Self::HandoffPending => "HANDOFF_PENDING",
            Self::HumanControl => "HUMAN_CONTROL",
            Self::ResumeReconciliation => "RESUME_RECONCILIATION",
            Self::Completed => "COMPLETED",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub fn parse(value: &str) -> MissionResult<Self> {
        match value {
            "AGENT_CONTROL" => Ok(Self::AgentControl),
            "HANDOFF_PENDING" => Ok(Self::HandoffPending),
            "HUMAN_CONTROL" => Ok(Self::HumanControl),
            "RESUME_RECONCILIATION" => Ok(Self::ResumeReconciliation),
            "COMPLETED" => Ok(Self::Completed),
            "CANCELLED" => Ok(Self::Cancelled),
            _ => Err(MissionError::Validation(format!(
                "unknown takeover status '{value}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LeaseOwner {
    Agent,
    Transitioning,
    Human,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlLease {
    pub thread_id: String,
    pub owner: LeaseOwner,
    pub write_locked: bool,
    pub input_locked: bool,
    pub acquired_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl ControlLease {
    pub fn agent(thread_id: impl Into<String>, now: DateTime<Utc>) -> Self {
        Self {
            thread_id: thread_id.into(),
            owner: LeaseOwner::Agent,
            write_locked: false,
            input_locked: false,
            acquired_at: now,
            expires_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub change_kind: String,
    pub diff_stat: String,
    #[serde(default)]
    pub unified_diff_excerpt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRecord {
    pub command_redacted: String,
    pub exit_code: Option<i32>,
    pub output_tail_redacted: String,
    pub ran_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TakeoverDelta {
    pub files_changed: Vec<ChangedFile>,
    pub commands_run: Vec<CommandRecord>,
    pub browser_state_changes: Vec<String>,
    pub user_note: Option<String>,
    pub before_checkpoint_ref: String,
    pub after_checkpoint_ref: String,
}

impl TakeoverDelta {
    pub fn validate(&self) -> MissionResult<()> {
        if self.before_checkpoint_ref.trim().is_empty()
            || self.after_checkpoint_ref.trim().is_empty()
        {
            return Err(MissionError::Validation(
                "takeover delta requires before and after checkpoint refs".to_string(),
            ));
        }
        if self.files_changed.is_empty()
            && self.commands_run.is_empty()
            && self.browser_state_changes.is_empty()
            && self.user_note.as_deref().is_none_or(str::is_empty)
        {
            return Err(MissionError::Validation(
                "takeover delta must record at least one human change, command, browser change, or note"
                    .to_string(),
            ));
        }
        let mut sensitive = String::new();
        for file in &self.files_changed {
            sensitive.push_str(&file.unified_diff_excerpt.clone().unwrap_or_default());
        }
        for command in &self.commands_run {
            sensitive.push_str(&command.command_redacted);
            sensitive.push_str(&command.output_tail_redacted);
        }
        for change in &self.browser_state_changes {
            sensitive.push_str(change);
        }
        if contains_unredacted_secret_pattern(&sensitive) {
            return Err(MissionError::Validation(
                "takeover delta contains secret-looking material; store only redacted values"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanTakeover {
    pub id: String,
    pub thread_id: String,
    pub mission_item_id: Option<String>,
    pub status: TakeoverStatus,
    pub before_checkpoint_ref: Option<String>,
    pub after_checkpoint_ref: Option<String>,
    pub takeover_delta: Option<TakeoverDelta>,
    pub user_note: Option<String>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TakeoverIntent {
    PauseProviderTurn,
    CaptureHiddenCheckpoint { phase: String },
    AcquireWriteInputLease,
    ReleaseWriteInputLease,
    InjectTakeoverDelta,
}

#[derive(Debug, Clone)]
pub struct TakeoverLeaseStateMachine {
    pub lease: ControlLease,
    pub takeover: Option<HumanTakeover>,
}

impl TakeoverLeaseStateMachine {
    pub fn new(thread_id: impl Into<String>, now: DateTime<Utc>) -> Self {
        Self {
            lease: ControlLease::agent(thread_id, now),
            takeover: None,
        }
    }

    pub fn status(&self) -> TakeoverStatus {
        self.takeover
            .as_ref()
            .map(|takeover| takeover.status)
            .unwrap_or(TakeoverStatus::AgentControl)
    }

    pub fn request_takeover(
        &mut self,
        mission_item_id: Option<String>,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<TakeoverIntent>> {
        if self.status() != TakeoverStatus::AgentControl {
            return Err(MissionError::InvalidTransition(format!(
                "cannot request takeover while status is {}",
                self.status().as_str()
            )));
        }
        let takeover = HumanTakeover {
            id: new_id("hto"),
            thread_id: self.lease.thread_id.clone(),
            mission_item_id,
            status: TakeoverStatus::HandoffPending,
            before_checkpoint_ref: None,
            after_checkpoint_ref: None,
            takeover_delta: None,
            user_note: None,
            started_at: now,
            completed_at: None,
        };
        self.lease.owner = LeaseOwner::Transitioning;
        self.lease.write_locked = true;
        self.lease.input_locked = true;
        self.lease.acquired_at = now;
        self.takeover = Some(takeover);
        Ok(vec![
            TakeoverIntent::PauseProviderTurn,
            TakeoverIntent::CaptureHiddenCheckpoint {
                phase: "BEFORE_TAKEOVER".to_string(),
            },
            TakeoverIntent::AcquireWriteInputLease,
        ])
    }

    pub fn complete_handoff(
        &mut self,
        before_checkpoint_ref: impl Into<String>,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        let takeover = self.active_takeover_mut()?;
        if takeover.status != TakeoverStatus::HandoffPending {
            return Err(MissionError::InvalidTransition(format!(
                "cannot complete handoff while status is {}",
                takeover.status.as_str()
            )));
        }
        let before_checkpoint_ref = before_checkpoint_ref.into();
        if before_checkpoint_ref.trim().is_empty() {
            return Err(MissionError::Validation(
                "before checkpoint ref cannot be empty".to_string(),
            ));
        }
        takeover.before_checkpoint_ref = Some(before_checkpoint_ref);
        takeover.status = TakeoverStatus::HumanControl;
        self.lease.owner = LeaseOwner::Human;
        self.lease.write_locked = true;
        self.lease.input_locked = true;
        self.lease.acquired_at = now;
        Ok(())
    }

    pub fn request_resume(&mut self, now: DateTime<Utc>) -> MissionResult<Vec<TakeoverIntent>> {
        let takeover = self.active_takeover_mut()?;
        if takeover.status != TakeoverStatus::HumanControl {
            return Err(MissionError::InvalidTransition(format!(
                "cannot resume while status is {}",
                takeover.status.as_str()
            )));
        }
        takeover.status = TakeoverStatus::ResumeReconciliation;
        self.lease.owner = LeaseOwner::Transitioning;
        self.lease.acquired_at = now;
        Ok(vec![
            TakeoverIntent::CaptureHiddenCheckpoint {
                phase: "AFTER_TAKEOVER".to_string(),
            },
            TakeoverIntent::InjectTakeoverDelta,
        ])
    }

    pub fn complete_resume(
        &mut self,
        after_checkpoint_ref: impl Into<String>,
        mut delta: TakeoverDelta,
        user_note: Option<String>,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<TakeoverIntent>> {
        let after_checkpoint_ref = after_checkpoint_ref.into();
        let takeover = self.active_takeover_mut()?;
        if takeover.status != TakeoverStatus::ResumeReconciliation {
            return Err(MissionError::InvalidTransition(format!(
                "cannot complete resume while status is {}",
                takeover.status.as_str()
            )));
        }
        let before = takeover.before_checkpoint_ref.clone().ok_or_else(|| {
            MissionError::Validation("handoff completed without before checkpoint".to_string())
        })?;
        delta.before_checkpoint_ref = before;
        delta.after_checkpoint_ref = after_checkpoint_ref.clone();
        if let Some(note) = user_note.clone().or_else(|| delta.user_note.clone()) {
            delta.user_note = Some(note);
        }
        delta.validate()?;

        takeover.after_checkpoint_ref = Some(after_checkpoint_ref);
        takeover.user_note = user_note.or_else(|| delta.user_note.clone());
        takeover.takeover_delta = Some(delta);
        takeover.status = TakeoverStatus::Completed;
        takeover.completed_at = Some(now);
        self.lease.owner = LeaseOwner::Agent;
        self.lease.write_locked = false;
        self.lease.input_locked = false;
        self.lease.acquired_at = now;
        Ok(vec![
            TakeoverIntent::ReleaseWriteInputLease,
            TakeoverIntent::InjectTakeoverDelta,
        ])
    }

    pub fn cancel(&mut self, now: DateTime<Utc>) -> MissionResult<Vec<TakeoverIntent>> {
        let takeover = self.active_takeover_mut()?;
        if matches!(
            takeover.status,
            TakeoverStatus::Completed | TakeoverStatus::Cancelled
        ) {
            return Err(MissionError::InvalidTransition(format!(
                "cannot cancel takeover while status is {}",
                takeover.status.as_str()
            )));
        }
        takeover.status = TakeoverStatus::Cancelled;
        takeover.completed_at = Some(now);
        self.lease.owner = LeaseOwner::Agent;
        self.lease.write_locked = false;
        self.lease.input_locked = false;
        self.lease.acquired_at = now;
        Ok(vec![TakeoverIntent::ReleaseWriteInputLease])
    }

    fn active_takeover_mut(&mut self) -> MissionResult<&mut HumanTakeover> {
        self.takeover.as_mut().ok_or_else(|| {
            MissionError::InvalidTransition("no takeover has been requested".to_string())
        })
    }
}

fn contains_unredacted_secret_pattern(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("begin private key")
        || lower.contains("password=")
        || lower.contains("secret=")
        || lower.contains("token=")
        || lower.contains("api_key=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_moves_through_lease_states_and_produces_delta() {
        let now = Utc::now();
        let mut machine = TakeoverLeaseStateMachine::new("thr_test", now);
        let intents = machine
            .request_takeover(Some("mi_1".to_string()), now)
            .unwrap();
        assert_eq!(machine.status(), TakeoverStatus::HandoffPending);
        assert!(intents.contains(&TakeoverIntent::PauseProviderTurn));
        assert_eq!(machine.lease.owner, LeaseOwner::Transitioning);
        assert!(machine.lease.write_locked);

        machine
            .complete_handoff("refs/opensui/checkpoints/thr_test/before", now)
            .unwrap();
        assert_eq!(machine.status(), TakeoverStatus::HumanControl);
        assert_eq!(machine.lease.owner, LeaseOwner::Human);

        machine.request_resume(now).unwrap();
        let delta = TakeoverDelta {
            files_changed: vec![ChangedFile {
                path: "src/lib.rs".to_string(),
                change_kind: "modified".to_string(),
                diff_stat: "1 file changed, 2 insertions".to_string(),
                unified_diff_excerpt: None,
            }],
            commands_run: Vec::new(),
            browser_state_changes: Vec::new(),
            user_note: Some("I fixed the migration; do not edit it again".to_string()),
            before_checkpoint_ref: String::new(),
            after_checkpoint_ref: String::new(),
        };
        machine
            .complete_resume("refs/opensui/checkpoints/thr_test/after", delta, None, now)
            .unwrap();
        assert_eq!(machine.status(), TakeoverStatus::Completed);
        assert_eq!(machine.lease.owner, LeaseOwner::Agent);
        let takeover = machine.takeover.as_ref().unwrap();
        let delta = takeover.takeover_delta.as_ref().unwrap();
        assert_eq!(
            delta.before_checkpoint_ref,
            "refs/opensui/checkpoints/thr_test/before"
        );
        assert_eq!(
            delta.after_checkpoint_ref,
            "refs/opensui/checkpoints/thr_test/after"
        );
    }

    #[test]
    fn empty_or_checkpointless_delta_is_rejected() {
        let delta = TakeoverDelta {
            files_changed: Vec::new(),
            commands_run: Vec::new(),
            browser_state_changes: Vec::new(),
            user_note: None,
            before_checkpoint_ref: String::new(),
            after_checkpoint_ref: String::new(),
        };
        assert!(delta.validate().is_err());
    }

    #[test]
    fn secret_looking_takeover_evidence_is_rejected() {
        let delta = TakeoverDelta {
            files_changed: Vec::new(),
            commands_run: vec![CommandRecord {
                command_redacted: "export TOKEN=supersecret".to_string(),
                exit_code: Some(0),
                output_tail_redacted: String::new(),
                ran_at: Utc::now(),
            }],
            browser_state_changes: Vec::new(),
            user_note: None,
            before_checkpoint_ref: "before".to_string(),
            after_checkpoint_ref: "after".to_string(),
        };
        assert!(delta.validate().is_err());
    }
}
