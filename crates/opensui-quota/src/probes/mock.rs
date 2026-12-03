use std::sync::Mutex;

use async_trait::async_trait;

use crate::error::{QuotaError, QuotaResult};
use crate::probe::{
    FailureClassification, ProviderFailure, ProviderQuotaProbe, ProviderStreamEvent,
    QuotaProbeInput, QuotaProbeOutput, QuotaWindowUpdate,
};
use crate::types::QuotaSnapshot;

/// Deterministic probe for tests and local development.
pub struct MockQuotaProbe {
    kind: &'static str,
    snapshot: Mutex<Option<QuotaSnapshot>>,
    failure_message: Mutex<Option<String>>,
    stream_update: Mutex<Option<QuotaWindowUpdate>>,
    classification: Mutex<Option<FailureClassification>>,
}

impl std::fmt::Debug for MockQuotaProbe {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MockQuotaProbe")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl MockQuotaProbe {
    pub fn new(kind: &'static str, snapshot: QuotaSnapshot) -> Self {
        Self {
            kind,
            snapshot: Mutex::new(Some(snapshot)),
            failure_message: Mutex::new(None),
            stream_update: Mutex::new(None),
            classification: Mutex::new(None),
        }
    }

    pub fn failing(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            snapshot: Mutex::new(None),
            failure_message: Mutex::new(Some(message.into())),
            stream_update: Mutex::new(None),
            classification: Mutex::new(None),
        }
    }

    pub fn set_snapshot(&self, snapshot: QuotaSnapshot) {
        *self.snapshot.lock().expect("mock snapshot mutex poisoned") = Some(snapshot);
        *self
            .failure_message
            .lock()
            .expect("mock failure mutex poisoned") = None;
    }

    pub fn set_failure(&self, message: impl Into<String>) {
        *self
            .failure_message
            .lock()
            .expect("mock failure mutex poisoned") = Some(message.into());
    }

    pub fn set_stream_update(&self, update: QuotaWindowUpdate) {
        *self
            .stream_update
            .lock()
            .expect("mock stream mutex poisoned") = Some(update);
    }

    pub fn set_classification(&self, classification: FailureClassification) {
        *self
            .classification
            .lock()
            .expect("mock classification mutex poisoned") = Some(classification);
    }
}

#[async_trait]
impl ProviderQuotaProbe for MockQuotaProbe {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn probe(&self, input: QuotaProbeInput) -> QuotaResult<QuotaProbeOutput> {
        if let Some(message) = self
            .failure_message
            .lock()
            .expect("mock failure mutex poisoned")
            .clone()
        {
            return Err(QuotaError::Probe(message));
        }
        let snapshot = self
            .snapshot
            .lock()
            .expect("mock snapshot mutex poisoned")
            .clone()
            .map(|mut snapshot| {
                snapshot.provider_account_id = input.provider_account.id.clone();
                snapshot
            })
            .ok_or_else(|| QuotaError::Unavailable("mock probe has no snapshot".into()))?;
        Ok(QuotaProbeOutput::new(snapshot))
    }

    fn parse_stream_event(&self, _event: &ProviderStreamEvent) -> Option<QuotaWindowUpdate> {
        self.stream_update
            .lock()
            .expect("mock stream mutex poisoned")
            .clone()
    }

    fn classify_failure(&self, _failure: &ProviderFailure) -> FailureClassification {
        self.classification
            .lock()
            .expect("mock classification mutex poisoned")
            .clone()
            .unwrap_or_else(FailureClassification::unknown)
    }
}
