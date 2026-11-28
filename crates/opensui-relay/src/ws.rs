use std::net::SocketAddr;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use opensui_connect::relay_frames::{RelayFrame, MAX_RELAY_FRAME_BYTES};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::control::{verify_host_registration, RelayControlMessage, RELAY_CONTROL_VERSION};
use crate::server::RelayState;

pub async fn ws_upgrade_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    State(state): State<RelayState>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_RELAY_FRAME_BYTES + 1024)
        .max_frame_size(MAX_RELAY_FRAME_BYTES + 1024)
        .on_upgrade(move |socket| handle_socket(socket, state, remote))
}

async fn handle_socket(socket: WebSocket, state: RelayState, remote: SocketAddr) {
    crate::metrics::RelayMetrics::inc(&state.metrics.websocket_connections_total);
    let (mut sink, mut stream) = socket.split();
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = outbound_rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
    });

    let conn_id = state.router.register_connection(outbound_tx.clone()).await;
    let nonce = Uuid::new_v4().to_string();
    let hello = RelayControlMessage::server_hello(nonce.clone(), state.relay_epoch.clone());
    if let Ok(text) = hello.to_json_text() {
        let _ = outbound_tx.send(Message::Text(text.into()));
    }

    let ip_key = format!("ip:{}", remote.ip());
    while let Some(message) = stream.next().await {
        if !state.rate_limiter.check(&ip_key) {
            break;
        }
        let Ok(message) = message else { break };
        match message {
            Message::Text(text) => {
                let control = match RelayControlMessage::from_json_text(&text) {
                    Ok(control) => control,
                    Err(_) => break,
                };
                if !handle_control(&state, conn_id, &nonce, control, &outbound_tx).await {
                    break;
                }
            }
            Message::Binary(bytes) => {
                let frame = match RelayFrame::decode(&bytes) {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                if let RelayFrame::Open { mailbox_id, .. } = &frame {
                    if !state
                        .rate_limiter
                        .check(&format!("mailbox-open:{mailbox_id}"))
                    {
                        break;
                    }
                }
                if state.router.handle_frame(conn_id, frame).await.is_err() {
                    break;
                }
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => {}
        }
    }

    state.router.unregister_connection(conn_id).await;
    drop(outbound_tx);
    writer.abort();
}

async fn handle_control(
    state: &RelayState,
    conn_id: u64,
    nonce: &str,
    control: RelayControlMessage,
    outbound_tx: &mpsc::UnboundedSender<Message>,
) -> bool {
    match control {
        RelayControlMessage::RegisterHost {
            v,
            mailbox_id,
            noise_public_key,
            signing_public_key,
            signature,
        } => {
            let valid = v == RELAY_CONTROL_VERSION
                && verify_host_registration(
                    &mailbox_id,
                    nonce,
                    &noise_public_key,
                    &signing_public_key,
                    &signature,
                    &state.relay_epoch,
                )
                .is_ok()
                && state
                    .router
                    .register_host(conn_id, &mailbox_id)
                    .await
                    .is_ok();
            send_control(
                outbound_tx,
                RelayControlMessage::RegisterHostAck {
                    accepted: valid,
                    error: if valid {
                        None
                    } else {
                        Some("registration-rejected".to_string())
                    },
                },
            );
            valid
        }
        RelayControlMessage::RegisterClient {
            v,
            client_instance_id,
        } => {
            let valid = v == RELAY_CONTROL_VERSION
                && !client_instance_id.is_empty()
                && client_instance_id.len() <= 256
                && state.router.register_client(conn_id).await.is_ok();
            send_control(
                outbound_tx,
                RelayControlMessage::RegisterClientAck {
                    accepted: valid,
                    error: if valid {
                        None
                    } else {
                        Some("registration-rejected".to_string())
                    },
                },
            );
            valid
        }
        _ => false,
    }
}

fn send_control(tx: &mpsc::UnboundedSender<Message>, control: RelayControlMessage) {
    if let Ok(text) = control.to_json_text() {
        let _ = tx.send(Message::Text(text.into()));
    }
}
