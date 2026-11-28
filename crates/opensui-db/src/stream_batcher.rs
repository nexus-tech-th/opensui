use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Coalesces high-frequency streamed token deltas in memory before flushing to SQLite,
/// preventing the SQLite WAL write amplification observed in naive per-token event stores.
#[derive(Debug, Clone)]
pub struct StreamBatcher {
    flush_interval: Duration,
    max_buffer_bytes: usize,
    buffers: Arc<Mutex<HashMap<String, BufferedDelta>>>,
}

#[derive(Debug, Clone)]
struct BufferedDelta {
    thread_id: String,
    message_id: String,
    content: String,
    delta_count: usize,
    first_buffered_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushedChunk {
    pub thread_id: String,
    pub message_id: String,
    pub content: String,
    pub coalesced_deltas: usize,
}

impl StreamBatcher {
    pub fn new(flush_interval: Duration, max_buffer_bytes: usize) -> Self {
        Self {
            flush_interval,
            max_buffer_bytes,
            buffers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Push a token delta; returns `Some(FlushedChunk)` immediately if the byte cap or interval threshold is exceeded.
    pub async fn push(
        &self,
        thread_id: &str,
        message_id: &str,
        delta: &str,
    ) -> Option<FlushedChunk> {
        let mut guard = self.buffers.lock().await;
        let key = format!("{thread_id}:{message_id}");
        let entry = guard.entry(key.clone()).or_insert_with(|| BufferedDelta {
            thread_id: thread_id.to_string(),
            message_id: message_id.to_string(),
            content: String::new(),
            delta_count: 0,
            first_buffered_at: Instant::now(),
        });
        entry.content.push_str(delta);
        entry.delta_count += 1;

        if entry.content.len() >= self.max_buffer_bytes
            || entry.first_buffered_at.elapsed() >= self.flush_interval
        {
            let taken = guard.remove(&key)?;
            Some(FlushedChunk {
                thread_id: taken.thread_id,
                message_id: taken.message_id,
                content: taken.content,
                coalesced_deltas: taken.delta_count,
            })
        } else {
            None
        }
    }

    /// Force flush a specific message buffer (e.g., on turn completion or tool boundary).
    pub async fn flush_message(&self, thread_id: &str, message_id: &str) -> Option<FlushedChunk> {
        let mut guard = self.buffers.lock().await;
        let key = format!("{thread_id}:{message_id}");
        let taken = guard.remove(&key)?;
        Some(FlushedChunk {
            thread_id: taken.thread_id,
            message_id: taken.message_id,
            content: taken.content,
            coalesced_deltas: taken.delta_count,
        })
    }

    /// Flush all buffers older than `flush_interval`.
    pub async fn flush_due(&self) -> Vec<FlushedChunk> {
        let mut guard = self.buffers.lock().await;
        let due_keys: Vec<String> = guard
            .iter()
            .filter(|(_, v)| v.first_buffered_at.elapsed() >= self.flush_interval)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::with_capacity(due_keys.len());
        for k in due_keys {
            if let Some(taken) = guard.remove(&k) {
                out.push(flushed_chunk(taken));
            }
        }
        out
    }

    /// Flush every buffered message, preserving each thread/message boundary. Engine
    /// shutdown and turn-finalization paths use this so no token tail is stranded in memory.
    pub async fn flush_all(&self) -> Vec<FlushedChunk> {
        let mut guard = self.buffers.lock().await;
        guard
            .drain()
            .map(|(_, taken)| flushed_chunk(taken))
            .collect()
    }

    pub async fn pending_message_count(&self) -> usize {
        self.buffers.lock().await.len()
    }
}

fn flushed_chunk(taken: BufferedDelta) -> FlushedChunk {
    FlushedChunk {
        thread_id: taken.thread_id,
        message_id: taken.message_id,
        content: taken.content,
        coalesced_deltas: taken.delta_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn coalesces_many_small_deltas_into_single_chunk() {
        let batcher = StreamBatcher::new(Duration::from_millis(250), 64);
        assert!(batcher.push("t1", "m1", "Hello ").await.is_none());
        assert!(batcher.push("t1", "m1", "OpenSUI ").await.is_none());
        assert!(batcher.push("t1", "m1", "水!").await.is_none());

        let flushed = batcher.flush_message("t1", "m1").await.expect("chunk");
        assert_eq!(flushed.content, "Hello OpenSUI 水!");
        assert_eq!(flushed.coalesced_deltas, 3);
    }

    #[tokio::test]
    async fn flush_all_drains_every_message_boundary_for_engine_shutdown() {
        let batcher = StreamBatcher::new(Duration::from_secs(60), 1024);
        batcher.push("t1", "m1", "alpha").await;
        batcher.push("t1", "m1", "-one").await;
        batcher.push("t2", "m2", "beta").await;
        assert_eq!(batcher.pending_message_count().await, 2);

        let mut chunks = batcher.flush_all().await;
        chunks.sort_by(|a, b| a.message_id.cmp(&b.message_id));
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].content, "alpha-one");
        assert_eq!(chunks[0].coalesced_deltas, 2);
        assert_eq!(chunks[1].content, "beta");
        assert_eq!(batcher.pending_message_count().await, 0);
    }
}
