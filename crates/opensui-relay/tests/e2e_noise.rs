use std::net::SocketAddr;

use futures_util::{SinkExt, StreamExt};
use opensui_connect::identity::IdentityKeypair;
use opensui_connect::noise::{connect_prologue, NoiseHandshake};
use opensui_connect::relay_frames::{RelayFrame, DEFAULT_MAX_CHUNK_BYTES};
use opensui_relay::control::{
    derive_mailbox_id, host_registration_message, RelayControlMessage, HOST_REGISTRATION_DOMAIN,
    RELAY_CONTROL_VERSION,
};
use opensui_relay::{build_app, RelayState};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

type TestWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn start_relay() -> (SocketAddr, String, tokio::task::JoinHandle<()>) {
    let epoch = "epoch-e2e".to_string();
    let state = RelayState::new(epoch.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_app(state);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, epoch, server)
}

async fn read_control(ws: &mut TestWs) -> RelayControlMessage {
    loop {
        match ws.next().await.expect("websocket closed").unwrap() {
            Message::Text(text) => {
                return serde_json::from_str(&text).expect("valid control json");
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected websocket message while waiting for control: {other:?}"),
        }
    }
}

async fn read_relay_frame(ws: &mut TestWs) -> RelayFrame {
    loop {
        match ws.next().await.expect("websocket closed").unwrap() {
            Message::Binary(bytes) => {
                return RelayFrame::decode(&bytes).expect("valid relay frame");
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected websocket message while waiting for frame: {other:?}"),
        }
    }
}

async fn send_relay_frame(ws: &mut TestWs, frame: RelayFrame) -> Vec<u8> {
    let encoded = frame.encode().unwrap();
    ws.send(Message::Binary(encoded.clone().into()))
        .await
        .unwrap();
    encoded
}

async fn connect_host(url: &str, identity: &IdentityKeypair, epoch: &str) -> (TestWs, String) {
    let (mut ws, _) = connect_async(url).await.unwrap();
    let hello = read_control(&mut ws).await;
    let RelayControlMessage::ServerHello { nonce, .. } = hello else {
        panic!("expected server hello")
    };
    let noise_public_key = identity.noise_public_key_b64();
    let mailbox_id = derive_mailbox_id(&noise_public_key, epoch).unwrap();
    let proof_message = host_registration_message(&mailbox_id, &nonce, &noise_public_key);
    let signature = identity.sign_message(HOST_REGISTRATION_DOMAIN, &proof_message);
    let register = RelayControlMessage::RegisterHost {
        v: RELAY_CONTROL_VERSION,
        mailbox_id: mailbox_id.clone(),
        noise_public_key,
        signing_public_key: identity.signing_public_key_b64(),
        signature,
    };
    ws.send(Message::Text(
        serde_json::to_string(&register).unwrap().into(),
    ))
    .await
    .unwrap();
    let ack = read_control(&mut ws).await;
    assert!(matches!(
        ack,
        RelayControlMessage::RegisterHostAck { accepted: true, .. }
    ));
    (ws, mailbox_id)
}

async fn connect_client(url: &str) -> TestWs {
    let (mut ws, _) = connect_async(url).await.unwrap();
    let _hello = read_control(&mut ws).await;
    let register = RelayControlMessage::RegisterClient {
        v: RELAY_CONTROL_VERSION,
        client_instance_id: "mobile-e2e".to_string(),
    };
    ws.send(Message::Text(
        serde_json::to_string(&register).unwrap().into(),
    ))
    .await
    .unwrap();
    let ack = read_control(&mut ws).await;
    assert!(matches!(
        ack,
        RelayControlMessage::RegisterClientAck { accepted: true, .. }
    ));
    ws
}

#[tokio::test]
async fn noise_xxpsk3_peers_exchange_encrypted_rpc_frames_through_live_zero_knowledge_relay() {
    let (addr, epoch, server) = start_relay().await;
    let url = format!("ws://{addr}/ws");
    let host_identity = IdentityKeypair::generate();
    let client_identity = IdentityKeypair::generate();
    let psk = [42u8; 32];
    let prologue = connect_prologue("env-e2e", "pairing");

    let (host_ws, mailbox_id) = connect_host(&url, &host_identity, &epoch).await;
    let host_identity_for_task = host_identity.clone();
    let client_fingerprint = client_identity.noise_fingerprint(false);
    let host_prologue = prologue.clone();
    let host_task = tokio::spawn(async move {
        let mut ws = host_ws;
        let open = read_relay_frame(&mut ws).await;
        let RelayFrame::Open {
            stream_id,
            client_instance_id,
            ..
        } = open
        else {
            panic!("host expected stream open")
        };
        assert_eq!(client_instance_id, "mobile-e2e");
        send_relay_frame(
            &mut ws,
            RelayFrame::OpenAck {
                stream_id,
                accepted: true,
                error: None,
            },
        )
        .await;

        let mut responder =
            NoiseHandshake::new_responder(&host_identity_for_task, &psk, &host_prologue).unwrap();
        let m1 = match read_relay_frame(&mut ws).await {
            RelayFrame::Data {
                stream_id: id,
                payload,
            } if id == stream_id => payload,
            other => panic!("host expected noise message 1, got {other:?}"),
        };
        responder.read_message(&m1).unwrap();
        let m2 = responder.write_message(&[]).unwrap();
        send_relay_frame(
            &mut ws,
            RelayFrame::Data {
                stream_id,
                payload: m2.into(),
            },
        )
        .await;
        let m3 = match read_relay_frame(&mut ws).await {
            RelayFrame::Data {
                stream_id: id,
                payload,
            } if id == stream_id => payload,
            other => panic!("host expected noise message 3, got {other:?}"),
        };
        responder.read_message(&m3).unwrap();
        let mut transport = responder.into_transport().unwrap();
        transport
            .verify_remote_fingerprint(&client_fingerprint)
            .unwrap();

        let encrypted_request = match read_relay_frame(&mut ws).await {
            RelayFrame::Data {
                stream_id: id,
                payload,
            } if id == stream_id => payload,
            other => panic!("host expected encrypted rpc request, got {other:?}"),
        };
        let plaintext = transport.decrypt(&encrypted_request).unwrap();
        assert_eq!(plaintext, b"client-secret-rpc-ping");
        let response = transport.encrypt(b"host-secret-rpc-pong").unwrap();
        send_relay_frame(
            &mut ws,
            RelayFrame::Data {
                stream_id,
                payload: response.into(),
            },
        )
        .await;
    });

    let mut client_ws = connect_client(&url).await;
    let stream_id = 0x51e2_u64;
    send_relay_frame(
        &mut client_ws,
        RelayFrame::Open {
            v: 1,
            mailbox_id,
            stream_id,
            client_instance_id: "mobile-e2e".to_string(),
            pairing_session_id: Some("pair-e2e".to_string()),
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
        },
    )
    .await;
    let ack = read_relay_frame(&mut client_ws).await;
    assert!(matches!(
        ack,
        RelayFrame::OpenAck {
            stream_id: id,
            accepted: true,
            ..
        } if id == stream_id
    ));

    let mut initiator = NoiseHandshake::new_initiator(&client_identity, &psk, &prologue).unwrap();
    let m1 = initiator.write_message(&[]).unwrap();
    send_relay_frame(
        &mut client_ws,
        RelayFrame::Data {
            stream_id,
            payload: m1.into(),
        },
    )
    .await;
    let m2 = match read_relay_frame(&mut client_ws).await {
        RelayFrame::Data {
            stream_id: id,
            payload,
        } if id == stream_id => payload,
        other => panic!("client expected noise message 2, got {other:?}"),
    };
    initiator.read_message(&m2).unwrap();
    let m3 = initiator.write_message(&[]).unwrap();
    send_relay_frame(
        &mut client_ws,
        RelayFrame::Data {
            stream_id,
            payload: m3.into(),
        },
    )
    .await;
    let mut client_transport = initiator.into_transport().unwrap();
    client_transport
        .verify_remote_fingerprint(&host_identity.noise_fingerprint(true))
        .unwrap();

    let ciphertext = client_transport.encrypt(b"client-secret-rpc-ping").unwrap();
    assert!(!ciphertext
        .windows(b"client-secret-rpc-ping".len())
        .any(|window| window == b"client-secret-rpc-ping"));
    let relay_visible_frame_bytes = send_relay_frame(
        &mut client_ws,
        RelayFrame::Data {
            stream_id,
            payload: ciphertext.into(),
        },
    )
    .await;
    // This is the exact outer binary frame the relay routes. It contains stream metadata
    // and ciphertext only; no application plaintext is visible to the relay data path.
    assert!(!relay_visible_frame_bytes
        .windows(b"client-secret-rpc-ping".len())
        .any(|window| window == b"client-secret-rpc-ping"));

    let encrypted_response = match read_relay_frame(&mut client_ws).await {
        RelayFrame::Data {
            stream_id: id,
            payload,
        } if id == stream_id => payload,
        other => panic!("client expected encrypted rpc response, got {other:?}"),
    };
    assert!(!encrypted_response
        .windows(b"host-secret-rpc-pong".len())
        .any(|window| window == b"host-secret-rpc-pong"));
    let response = client_transport.decrypt(&encrypted_response).unwrap();
    assert_eq!(response, b"host-secret-rpc-pong");

    host_task.await.unwrap();
    server.abort();
}
