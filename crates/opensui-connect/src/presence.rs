use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientSurface {
    Desktop,
    Web,
    Mobile,
    Extension,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PresenceSignal {
    UserTyped {
        at: DateTime<Utc>,
    },
    UserSent {
        at: DateTime<Utc>,
    },
    UserAnswered {
        attention_id: String,
        at: DateTime<Utc>,
    },
    ClientVisible {
        surface: ClientSurface,
        at: DateTime<Utc>,
    },
    ClientHidden {
        surface: ClientSurface,
        at: DateTime<Utc>,
    },
    DeviceAway {
        away: bool,
        at: DateTime<Utc>,
    },
}

/// Explicit presence tracker. There is deliberately no `record_api_read` or passive
/// sync activity input: passive reads never become user presence and therefore can
/// never suppress mobile push.
#[derive(Debug, Default)]
pub struct ExplicitPresenceTracker {
    last_typed_or_sent_at: Option<DateTime<Utc>>,
    answered: HashMap<String, DateTime<Utc>>,
    visible_surfaces: HashMap<ClientSurface, DateTime<Utc>>,
    away: bool,
}

impl ExplicitPresenceTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, signal: PresenceSignal) {
        match signal {
            PresenceSignal::UserTyped { at } | PresenceSignal::UserSent { at } => {
                self.last_typed_or_sent_at = Some(match self.last_typed_or_sent_at {
                    Some(existing) if existing > at => existing,
                    _ => at,
                });
            }
            PresenceSignal::UserAnswered { attention_id, at } => {
                self.answered.insert(attention_id, at);
            }
            PresenceSignal::ClientVisible { surface, at } => {
                self.visible_surfaces.insert(surface, at);
            }
            PresenceSignal::ClientHidden { surface, .. } => {
                self.visible_surfaces.remove(&surface);
            }
            PresenceSignal::DeviceAway { away, .. } => {
                self.away = away;
            }
        }
    }

    /// Deliberately a no-op used by integration tests and callers to document that
    /// passive API/sync reads are not user activity.
    pub fn record_passive_api_read(&self) {}

    /// Suppression requires both explicit recent input and a currently visible client
    /// surface. Visibility alone is never enough.
    pub fn should_suppress_push(&self, attention_id: Option<&str>, now: DateTime<Utc>) -> bool {
        if self.away {
            return false;
        }
        if let Some(attention_id) = attention_id {
            if self.answered.contains_key(attention_id) {
                return true;
            }
        }
        let explicit_recent = self
            .last_typed_or_sent_at
            .map(|at| now - at <= Duration::seconds(30))
            .unwrap_or(false);
        // A surface in this map is currently visible; the timestamp records when it
        // became visible, not a freshness window. Presence semantics require recent
        // explicit input on a currently visible client — not a recently changed client.
        let currently_visible = !self.visible_surfaces.is_empty();
        explicit_recent && currently_visible
    }

    pub fn answered_at(&self, attention_id: &str) -> Option<DateTime<Utc>> {
        self.answered.get(attention_id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_reads_never_suppress_mobile_push() {
        let tracker = ExplicitPresenceTracker::new();
        tracker.record_passive_api_read();
        assert!(!tracker.should_suppress_push(Some("att"), Utc::now()));
    }

    #[test]
    fn visibility_alone_does_not_suppress_push() {
        let mut tracker = ExplicitPresenceTracker::new();
        let now = Utc::now();
        tracker.record(PresenceSignal::ClientVisible {
            surface: ClientSurface::Desktop,
            at: now,
        });
        assert!(!tracker.should_suppress_push(Some("att"), now));
    }

    #[test]
    fn explicit_recent_input_on_visible_client_suppresses_push() {
        let mut tracker = ExplicitPresenceTracker::new();
        let now = Utc::now();
        tracker.record(PresenceSignal::ClientVisible {
            surface: ClientSurface::Desktop,
            at: now,
        });
        tracker.record(PresenceSignal::UserTyped { at: now });
        assert!(tracker.should_suppress_push(Some("att"), now));
    }

    #[test]
    fn long_visible_client_still_counts_as_visible_when_input_is_recent() {
        let mut tracker = ExplicitPresenceTracker::new();
        let now = Utc::now();
        tracker.record(PresenceSignal::ClientVisible {
            surface: ClientSurface::Desktop,
            at: now - Duration::hours(2),
        });
        tracker.record(PresenceSignal::UserTyped { at: now });
        assert!(tracker.should_suppress_push(Some("att"), now));
    }

    #[test]
    fn answered_attention_suppresses_or_cancels_duplicate_push() {
        let mut tracker = ExplicitPresenceTracker::new();
        let now = Utc::now();
        tracker.record(PresenceSignal::UserAnswered {
            attention_id: "att-1".to_string(),
            at: now,
        });
        assert!(tracker.should_suppress_push(Some("att-1"), now));
        assert!(!tracker.should_suppress_push(Some("att-2"), now));
    }
}
