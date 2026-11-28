use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::extract::ws::Message;
use opensui_connect::relay_frames::{
    RelayCloseReason, RelayErrorCode, RelayFrame, DEFAULT_MAX_CHUNK_BYTES, MAX_RELAY_FRAME_BYTES,
};
use tokio::sync::{mpsc, RwLock};

use crate::error::{RelayError, RelayResult};
use crate::metrics::RelayMetrics;

pub type OutboundTx = mpsc::UnboundedSender<Message>;

const MAX_STREAMS_PER_CLIENT: usize = 64;
const MAX_ACTIVE_STREAMS_TOTAL: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionKind {
    Host,
    Client,
}

#[derive(Debug)]
struct ConnectionEntry {
    kind: Option<ConnectionKind>,
    tx: OutboundTx,
}

#[derive(Debug)]
struct HostEntry {
    conn_id: u64,
}

#[derive(Debug)]
struct StreamRoute {
    client_conn_id: u64,
    host_conn_id: u64,
    open_acknowledged: bool,
    max_chunk_bytes: u32,
    client_to_host_credit: u32,
    host_to_client_credit: u32,
}

#[derive(Debug, Default)]
struct RouterInner {
    connections: HashMap<u64, ConnectionEntry>,
    hosts: HashMap<String, HostEntry>,
    streams: HashMap<u64, StreamRoute>,
}

/// Zero-knowledge mailbox/stream router. It routes outer relay frames solely by stream
/// metadata. `Data.payload` is opaque bytes and is never parsed, copied into logs, or
/// persisted by this router.
pub struct RelayRouter {
    inner: Arc<RwLock<RouterInner>>,
    next_connection_id: Arc<AtomicU64>,
    metrics: Arc<RelayMetrics>,
}

impl Clone for RelayRouter {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            next_connection_id: Arc::clone(&self.next_connection_id),
            metrics: Arc::clone(&self.metrics),
        }
    }
}

impl RelayRouter {
    pub fn new(metrics: Arc<RelayMetrics>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(RouterInner::default())),
            next_connection_id: Arc::new(AtomicU64::new(1)),
            metrics,
        }
    }

    pub async fn register_connection(&self, tx: OutboundTx) -> u64 {
        let conn_id = self.next_connection_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .write()
            .await
            .connections
            .insert(conn_id, ConnectionEntry { kind: None, tx });
        conn_id
    }

    pub async fn register_host(&self, conn_id: u64, mailbox_id: &str) -> RelayResult<()> {
        if mailbox_id.is_empty() || mailbox_id.len() > 256 {
            return Err(RelayError::InvalidInput(
                "invalid mailbox id length".to_string(),
            ));
        }
        let mut inner = self.inner.write().await;
        if inner.hosts.contains_key(mailbox_id) {
            return Err(RelayError::MailboxConflict);
        }
        let conn = inner
            .connections
            .get_mut(&conn_id)
            .ok_or_else(|| RelayError::InvalidInput("unknown websocket connection".to_string()))?;
        if conn.kind.is_some() {
            return Err(RelayError::InvalidInput(
                "connection is already registered".to_string(),
            ));
        }
        conn.kind = Some(ConnectionKind::Host);
        inner
            .hosts
            .insert(mailbox_id.to_string(), HostEntry { conn_id });
        self.sync_active_metrics(&inner);
        Ok(())
    }

    pub async fn register_client(&self, conn_id: u64) -> RelayResult<()> {
        let mut inner = self.inner.write().await;
        let conn = inner
            .connections
            .get_mut(&conn_id)
            .ok_or_else(|| RelayError::InvalidInput("unknown websocket connection".to_string()))?;
        if conn.kind.is_some() {
            return Err(RelayError::InvalidInput(
                "connection is already registered".to_string(),
            ));
        }
        conn.kind = Some(ConnectionKind::Client);
        Ok(())
    }

    pub async fn handle_frame(&self, conn_id: u64, frame: RelayFrame) -> RelayResult<()> {
        let mut inner = self.inner.write().await;
        let result = self.handle_frame_locked(&mut inner, conn_id, frame);
        if result.is_err() {
            RelayMetrics::inc(&self.metrics.rejected_frames_total);
        }
        result
    }

    fn handle_frame_locked(
        &self,
        inner: &mut RouterInner,
        conn_id: u64,
        frame: RelayFrame,
    ) -> RelayResult<()> {
        let Some(kind) = inner.connections.get(&conn_id).and_then(|conn| conn.kind) else {
            return Err(RelayError::InvalidInput(
                "connection must register before frames".to_string(),
            ));
        };
        match frame {
            RelayFrame::Open {
                v,
                mailbox_id,
                stream_id,
                client_instance_id,
                pairing_session_id,
                max_chunk_bytes,
            } => {
                if kind != ConnectionKind::Client {
                    return Err(RelayError::InvalidInput(
                        "only clients may open streams".to_string(),
                    ));
                }
                if v != opensui_connect::relay_frames::RELAY_FRAME_VERSION
                    || stream_id == 0
                    || client_instance_id.is_empty()
                    || max_chunk_bytes == 0
                    || max_chunk_bytes > DEFAULT_MAX_CHUNK_BYTES
                {
                    return Err(RelayError::InvalidInput(
                        "invalid stream open frame".to_string(),
                    ));
                }
                if inner.streams.contains_key(&stream_id) {
                    let error = RelayFrame::OpenAck {
                        stream_id,
                        accepted: false,
                        error: Some(RelayErrorCode::StreamExists),
                    };
                    let _ = send_frame_locked(inner, conn_id, &error);
                    return Err(RelayError::StreamConflict);
                }
                if inner.streams.len() >= MAX_ACTIVE_STREAMS_TOTAL
                    || inner
                        .streams
                        .values()
                        .filter(|route| route.client_conn_id == conn_id)
                        .count()
                        >= MAX_STREAMS_PER_CLIENT
                {
                    let error = RelayFrame::OpenAck {
                        stream_id,
                        accepted: false,
                        error: Some(RelayErrorCode::RateLimited),
                    };
                    let _ = send_frame_locked(inner, conn_id, &error);
                    return Err(RelayError::RateLimited);
                }
                let Some(host) = inner.hosts.get(&mailbox_id) else {
                    let error = RelayFrame::OpenAck {
                        stream_id,
                        accepted: false,
                        error: Some(RelayErrorCode::NoSuchMailbox),
                    };
                    let _ = send_frame_locked(inner, conn_id, &error);
                    return Err(RelayError::MailboxNotFound);
                };
                let host_conn_id = host.conn_id;
                inner.streams.insert(
                    stream_id,
                    StreamRoute {
                        client_conn_id: conn_id,
                        host_conn_id,
                        open_acknowledged: false,
                        max_chunk_bytes,
                        client_to_host_credit: max_chunk_bytes,
                        host_to_client_credit: max_chunk_bytes,
                    },
                );
                let outbound = RelayFrame::Open {
                    v,
                    mailbox_id,
                    stream_id,
                    client_instance_id,
                    pairing_session_id,
                    max_chunk_bytes,
                };
                send_frame_locked(inner, host_conn_id, &outbound)?;
                self.sync_active_metrics(inner);
                Ok(())
            }
            RelayFrame::OpenAck {
                stream_id,
                accepted,
                error,
            } => {
                if kind != ConnectionKind::Host {
                    return Err(RelayError::InvalidInput(
                        "only hosts may acknowledge streams".to_string(),
                    ));
                }
                let Some(route) = inner.streams.get_mut(&stream_id) else {
                    return Err(RelayError::StreamNotFound);
                };
                if route.host_conn_id != conn_id {
                    return Err(RelayError::InvalidInput(
                        "host does not own stream".to_string(),
                    ));
                }
                let client_conn_id = route.client_conn_id;
                route.open_acknowledged = accepted;
                let outbound = RelayFrame::OpenAck {
                    stream_id,
                    accepted,
                    error,
                };
                send_frame_locked(inner, client_conn_id, &outbound)?;
                if !accepted || error.is_some() {
                    inner.streams.remove(&stream_id);
                    self.sync_active_metrics(inner);
                }
                Ok(())
            }
            RelayFrame::Data { stream_id, payload } => {
                let Some(route) = inner.streams.get_mut(&stream_id) else {
                    return Err(RelayError::StreamNotFound);
                };
                if !route.open_acknowledged {
                    return Err(RelayError::InvalidInput(
                        "stream is not acknowledged".to_string(),
                    ));
                }
                if payload.len() > route.max_chunk_bytes as usize {
                    return Err(RelayError::FlowControlViolation);
                }
                let (target_conn, credit) = if conn_id == route.client_conn_id {
                    if kind != ConnectionKind::Client {
                        return Err(RelayError::InvalidInput(
                            "stream sender kind mismatch".to_string(),
                        ));
                    }
                    (route.host_conn_id, &mut route.client_to_host_credit)
                } else if conn_id == route.host_conn_id {
                    if kind != ConnectionKind::Host {
                        return Err(RelayError::InvalidInput(
                            "stream sender kind mismatch".to_string(),
                        ));
                    }
                    (route.client_conn_id, &mut route.host_to_client_credit)
                } else {
                    return Err(RelayError::InvalidInput(
                        "connection does not own stream".to_string(),
                    ));
                };
                let payload_len = payload.len() as u32;
                if *credit < payload_len {
                    return Err(RelayError::FlowControlViolation);
                }
                *credit -= payload_len;
                let outbound = RelayFrame::Data { stream_id, payload };
                send_frame_locked(inner, target_conn, &outbound)?;
                RelayMetrics::inc(&self.metrics.relayed_frames_total);
                RelayMetrics::add(&self.metrics.relayed_bytes_total, u64::from(payload_len));
                Ok(())
            }
            RelayFrame::Credit { stream_id, bytes } => {
                let Some(route) = inner.streams.get_mut(&stream_id) else {
                    return Err(RelayError::StreamNotFound);
                };
                if bytes == 0 {
                    return Err(RelayError::FlowControlViolation);
                }
                let (target_conn, credit) = if conn_id == route.client_conn_id {
                    // The client is granting additional host -> client capacity.
                    (route.host_conn_id, &mut route.host_to_client_credit)
                } else if conn_id == route.host_conn_id {
                    // The host is granting additional client -> host capacity.
                    (route.client_conn_id, &mut route.client_to_host_credit)
                } else {
                    return Err(RelayError::InvalidInput(
                        "connection does not own stream".to_string(),
                    ));
                };
                *credit = credit
                    .saturating_add(bytes)
                    .min(MAX_RELAY_FRAME_BYTES as u32);
                let outbound = RelayFrame::Credit { stream_id, bytes };
                send_frame_locked(inner, target_conn, &outbound)
            }
            RelayFrame::Close { stream_id, reason } => {
                let Some(route) = inner.streams.get(&stream_id) else {
                    return Err(RelayError::StreamNotFound);
                };
                let target_conn = if conn_id == route.client_conn_id {
                    route.host_conn_id
                } else if conn_id == route.host_conn_id {
                    route.client_conn_id
                } else {
                    return Err(RelayError::InvalidInput(
                        "connection does not own stream".to_string(),
                    ));
                };
                let outbound = RelayFrame::Close { stream_id, reason };
                let _ = send_frame_locked(inner, target_conn, &outbound);
                inner.streams.remove(&stream_id);
                self.sync_active_metrics(inner);
                Ok(())
            }
            RelayFrame::Ping { nonce } => {
                let pong = RelayFrame::Pong { nonce };
                send_frame_locked(inner, conn_id, &pong)
            }
            RelayFrame::Pong { .. } => Ok(()),
        }
    }

    pub async fn unregister_connection(&self, conn_id: u64) {
        let mut inner = self.inner.write().await;
        inner.connections.remove(&conn_id);
        inner.hosts.retain(|_, host| host.conn_id != conn_id);
        let affected: Vec<(u64, u64)> = inner
            .streams
            .iter()
            .filter(|(_, route)| route.client_conn_id == conn_id || route.host_conn_id == conn_id)
            .map(|(stream_id, route)| {
                let peer = if route.client_conn_id == conn_id {
                    route.host_conn_id
                } else {
                    route.client_conn_id
                };
                (*stream_id, peer)
            })
            .collect();
        for (stream_id, _) in &affected {
            inner.streams.remove(stream_id);
        }
        for (stream_id, peer) in affected {
            let close = RelayFrame::Close {
                stream_id,
                reason: RelayCloseReason::Normal,
            };
            let _ = send_frame_locked(&mut inner, peer, &close);
        }
        self.sync_active_metrics(&inner);
    }

    pub async fn active_counts(&self) -> (usize, usize, usize) {
        let inner = self.inner.read().await;
        (
            inner.connections.len(),
            inner.hosts.len(),
            inner.streams.len(),
        )
    }

    fn sync_active_metrics(&self, inner: &RouterInner) {
        self.metrics
            .active_mailboxes
            .store(inner.hosts.len() as u64, Ordering::Relaxed);
        self.metrics
            .active_streams
            .store(inner.streams.len() as u64, Ordering::Relaxed);
    }
}

fn send_frame_locked(inner: &mut RouterInner, conn_id: u64, frame: &RelayFrame) -> RelayResult<()> {
    let bytes = frame.encode()?;
    let conn = inner.connections.get(&conn_id).ok_or_else(|| {
        RelayError::InvalidInput("target websocket connection missing".to_string())
    })?;
    conn.tx
        .send(Message::Binary(bytes.into()))
        .map_err(|_| RelayError::InvalidInput("target websocket closed".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    async fn connection(router: &RelayRouter) -> (u64, mpsc::UnboundedReceiver<Message>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = router.register_connection(tx).await;
        (id, rx)
    }

    #[tokio::test]
    async fn open_ack_and_data_flow_between_client_and_host() {
        let metrics = RelayMetrics::shared();
        let router = RelayRouter::new(metrics);
        let (host, mut host_rx) = connection(&router).await;
        let (client, mut client_rx) = connection(&router).await;
        router.register_host(host, "mailbox").await.unwrap();
        router.register_client(client).await.unwrap();
        router
            .handle_frame(
                client,
                RelayFrame::Open {
                    v: 1,
                    mailbox_id: "mailbox".to_string(),
                    stream_id: 7,
                    client_instance_id: "client".to_string(),
                    pairing_session_id: None,
                    max_chunk_bytes: 1024,
                },
            )
            .await
            .unwrap();
        assert!(matches!(host_rx.recv().await, Some(Message::Binary(_))));
        router
            .handle_frame(
                host,
                RelayFrame::OpenAck {
                    stream_id: 7,
                    accepted: true,
                    error: None,
                },
            )
            .await
            .unwrap();
        assert!(matches!(client_rx.recv().await, Some(Message::Binary(_))));
        router
            .handle_frame(
                client,
                RelayFrame::Data {
                    stream_id: 7,
                    payload: Bytes::from_static(b"opaque"),
                },
            )
            .await
            .unwrap();
        let Some(Message::Binary(bytes)) = host_rx.recv().await else {
            panic!("expected data")
        };
        assert!(bytes.windows(6).any(|w| w == b"opaque"));
    }

    #[tokio::test]
    async fn flow_control_rejects_payload_above_credit() {
        let metrics = RelayMetrics::shared();
        let router = RelayRouter::new(metrics);
        let (host, mut host_rx) = connection(&router).await;
        let (client, mut _client_rx) = connection(&router).await;
        router.register_host(host, "mailbox").await.unwrap();
        router.register_client(client).await.unwrap();
        router
            .handle_frame(
                client,
                RelayFrame::Open {
                    v: 1,
                    mailbox_id: "mailbox".to_string(),
                    stream_id: 8,
                    client_instance_id: "client".to_string(),
                    pairing_session_id: None,
                    max_chunk_bytes: 4,
                },
            )
            .await
            .unwrap();
        let _ = host_rx.recv().await;
        router
            .handle_frame(
                host,
                RelayFrame::OpenAck {
                    stream_id: 8,
                    accepted: true,
                    error: None,
                },
            )
            .await
            .unwrap();
        assert!(router
            .handle_frame(
                client,
                RelayFrame::Data {
                    stream_id: 8,
                    payload: Bytes::from_static(b"too-long"),
                },
            )
            .await
            .is_err());
    }
}
