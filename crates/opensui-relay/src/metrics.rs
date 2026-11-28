use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Privacy-minimized relay counters. No IPs, mailbox ids, stream ids, plaintext,
/// ciphertext bytes, prompts, filenames, or push tokens are stored here.
#[derive(Debug, Default)]
pub struct RelayMetrics {
    pub websocket_connections_total: AtomicU64,
    pub active_mailboxes: AtomicU64,
    pub active_streams: AtomicU64,
    pub relayed_frames_total: AtomicU64,
    pub relayed_bytes_total: AtomicU64,
    pub rejected_frames_total: AtomicU64,
    pub pairing_offers_created_total: AtomicU64,
    pub pairing_offer_lookups_total: AtomicU64,
    pub opaque_push_forwarded_total: AtomicU64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RelayMetricsSnapshot {
    pub websocket_connections_total: u64,
    pub active_mailboxes: u64,
    pub active_streams: u64,
    pub relayed_frames_total: u64,
    pub relayed_bytes_total: u64,
    pub rejected_frames_total: u64,
    pub pairing_offers_created_total: u64,
    pub pairing_offer_lookups_total: u64,
    pub opaque_push_forwarded_total: u64,
}

impl RelayMetrics {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add(counter: &AtomicU64, value: u64) {
        counter.fetch_add(value, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> RelayMetricsSnapshot {
        RelayMetricsSnapshot {
            websocket_connections_total: self.websocket_connections_total.load(Ordering::Relaxed),
            active_mailboxes: self.active_mailboxes.load(Ordering::Relaxed),
            active_streams: self.active_streams.load(Ordering::Relaxed),
            relayed_frames_total: self.relayed_frames_total.load(Ordering::Relaxed),
            relayed_bytes_total: self.relayed_bytes_total.load(Ordering::Relaxed),
            rejected_frames_total: self.rejected_frames_total.load(Ordering::Relaxed),
            pairing_offers_created_total: self.pairing_offers_created_total.load(Ordering::Relaxed),
            pairing_offer_lookups_total: self.pairing_offer_lookups_total.load(Ordering::Relaxed),
            opaque_push_forwarded_total: self.opaque_push_forwarded_total.load(Ordering::Relaxed),
        }
    }

    pub fn prometheus_text(&self) -> String {
        let s = self.snapshot();
        format!(
            "opensui_relay_websocket_connections_total {}\n\
             opensui_relay_active_mailboxes {}\n\
             opensui_relay_active_streams {}\n\
             opensui_relay_relayed_frames_total {}\n\
             opensui_relay_relayed_bytes_total {}\n\
             opensui_relay_rejected_frames_total {}\n\
             opensui_relay_pairing_offers_created_total {}\n\
             opensui_relay_pairing_offer_lookups_total {}\n\
             opensui_relay_opaque_push_forwarded_total {}\n",
            s.websocket_connections_total,
            s.active_mailboxes,
            s.active_streams,
            s.relayed_frames_total,
            s.relayed_bytes_total,
            s.rejected_frames_total,
            s.pairing_offers_created_total,
            s.pairing_offer_lookups_total,
            s.opaque_push_forwarded_total
        )
    }
}
